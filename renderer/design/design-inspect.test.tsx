// Inspect on the design canvas (design mode v2 Phase 4a, S118–S122, S146,
// S148): the mounted canvas with a stand-in page that answers through the
// frame's own listener and the probe, as a real page's bridge would.

// Installs happy-dom and the fake IPC bridge; must stay the first import.
import {
  emitBotTestNotification,
  installBotTestIpc,
  type BotTestIpcCall,
} from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { AppCapabilitiesProvider, DISABLED_APP_CAPABILITIES } from "../lib/app-capabilities";
import { Toaster, TooltipProvider } from "../components/ui";
import { openLayer } from "../lib/layer-stack";
import {
  emptyDesignCanvas,
  type DesignCanvas,
  type DesignFrame,
} from "../shared/design-canvas/schema";
import type { DesignMeasure } from "../shared/design-canvas/measures";
import { isMacPlatform } from "../lib/ghostty-terminal/host-platform";
import { DesignCanvasRegion } from "./design-canvas-region";
import {
  addDesignElementChip,
  clearDesignElementChips,
  peekDesignElementChips,
} from "./element-chip-store";
import { rawInspected, rawInspectValues } from "./inspect-test-fixtures";
import { INSPECT_REPLY_TIMEOUT_MS } from "./design-inspect";

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    return next(specifier, context);
  },
});

const ORIGIN = "http://127.0.0.1:5173";
const GRANT = "b".repeat(52);
const WAIT = { timeout: 3000 };
const restoreRect = window.HTMLElement.prototype.getBoundingClientRect;

afterEach(() => {
  cleanup();
  window.HTMLElement.prototype.getBoundingClientRect = restoreRect;
  clearDesignElementChips("chat-1");
});

/** Every element measures as the 1000 × 800 canvas: a 1280-wide page shows at 1000, 1.28 page px to a screen px. */
function measureAt1000x800() {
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
    viewport: { width: 1280, height: 800 },
    scale: 0.5,
    ...overrides,
  } as DesignFrame;
}

const snapshot = (phase: "running" | "stopped") => ({
  workspaceId: "workspace-1",
  target: "single",
  apps: [
    {
      workspaceId: "workspace-1",
      appRoot: ".",
      source: "started",
      frameworkLabel: "Vite",
      phase,
      since: 1,
      revision: 1,
      ...(phase === "running" ? { origin: ORIGIN, port: 5173 } : {}),
    },
  ],
  candidates: [],
  chosen: [],
});

type Command = { type: string; requestId?: string; step?: string; x?: number; y?: number };
type Answer = (command: Command) => Record<string, unknown> | null | undefined;

/** The page's answers: what an inspect command gets, posted back from the page's own window. */
function componentAnswer(over: Record<string, unknown> = {}): Answer {
  return (command) =>
    command.type.startsWith("inspect-") && command.type !== "inspect-clear"
      ? {
          type: "inspected",
          requestId: command.requestId,
          element: rawInspected({
            source: {
              component: "PriceCard",
              owners: ["Pricing", "App"],
              path: "src/PriceCard.tsx",
              line: 12,
            },
            ...over,
          }),
        }
      : undefined;
}

/** Gives the frame's iframe a stand-in page and returns what it was sent. */
function standIn(
  iframe: HTMLIFrameElement,
  prefix: "aiden-app:" | "aiden-design:",
  answer: () => Answer,
) {
  const sent: Command[] = [];
  const guest = {
    postMessage(data: unknown) {
      const command = data as Command;
      const type = command.type.slice(prefix.length);
      sent.push({ ...command, type });
      const reply = answer()({ ...command, type });
      if (!reply) return;
      setTimeout(() => {
        window.dispatchEvent(
          new window.MessageEvent("message", {
            data: { ...reply, type: `${prefix}${reply.type as string}` },
            source: guest as unknown as Window,
            ...(prefix === "aiden-app:" ? { origin: ORIGIN } : {}),
          }),
        );
      }, 0);
    },
  };
  Object.defineProperty(iframe, "contentWindow", { configurable: true, get: () => guest });
  return { sent, guest };
}

function setup(
  doc: DesignCanvas,
  extra: Record<string, (...args: unknown[]) => unknown> = {},
): BotTestIpcCall[] {
  let revision = doc.revision;
  return installBotTestIpc({
    "designCanvas:get": () => doc,
    "designCanvas:save": () => ({ ok: true, revision: (revision += 1) }),
    "designCanvas:grant": () => ({ grant: GRANT }),
    "designCanvas:watch": () => undefined,
    "designCanvas:capture": () => ({ dataUrl: "data:image/png;base64,iVBORw0KGgo=" }),
    "designCanvas:view:get": () => null,
    "designCanvas:view": () => undefined,
    "designApp:status:get": () => snapshot("running"),
    "designCanvas:appFrameMount": () => ({ origin: ORIGIN }),
    "designCanvas:elementSource": (_chatId, request) => {
      const { path, line } = request as { path: string; line?: number };
      return { path: `web/${path}`, ...(line !== undefined ? { line } : {}) };
    },
    ...extra,
  });
}

/** Shows or hides the mounted canvas region, as the stacked layout's Chat pane does. */
let setRegionHidden: (hidden: boolean) => void = () => undefined;

async function mount(options: { designLive?: boolean; composer?: boolean } = {}) {
  measureAt1000x800();
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const tree = (hidden: boolean) => (
    <AppCapabilitiesProvider
      capabilities={{
        ...DISABLED_APP_CAPABILITIES,
        designMode: true,
        designLive: options.designLive ?? true,
      }}
    >
      <QueryClientProvider client={client}>
        <TooltipProvider>
          {options.composer ? <textarea aria-label="Composer" /> : null}
          <DesignCanvasRegion
            chatId="chat-1"
            workspaceId="workspace-1"
            width={1000}
            placement="split"
            hidden={hidden}
          />
        </TooltipProvider>
      </QueryClientProvider>
    </AppCapabilitiesProvider>
  );
  const { rerender } = render(tree(false));
  setRegionHidden = (hidden) => rerender(tree(hidden));
  await waitFor(
    () => assert.equal(screen.queryByRole("status", { name: "Loading canvas" }) === null, true),
    WAIT,
  );
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
  return screen.getByRole("region", { name: "Design canvas" });
}

/** The canvas with a live app frame whose page answers `answer`. */
async function mountApp(
  doc: DesignCanvas = canvasWith(appFrame()),
  answer: Answer = componentAnswer(),
  extra: Record<string, (...args: unknown[]) => unknown> = {},
  options: { composer?: boolean } = {},
) {
  const calls = setup(doc, extra);
  const region = await mount(options);
  const iframe = await waitFor(() => {
    const element = document.querySelector<HTMLIFrameElement>('iframe[data-app-frame-id="app-1"]');
    assert.ok(element);
    return element;
  }, WAIT);
  let current = answer;
  const page = standIn(iframe, "aiden-app:", () => current);
  return { calls, region, iframe, page, answerWith: (next: Answer) => (current = next) };
}

function canvasWith(...frames: DesignFrame[]): DesignCanvas {
  return { ...emptyDesignCanvas(), revision: 1, frames };
}

const nodeOf = (title: string) =>
  screen.getByRole("group", { name: title }).closest(".react-flow__node") as HTMLElement;
const key = (target: Element, code: string, init: Record<string, unknown> = {}) =>
  fireEvent.keyDown(target, {
    key: code.startsWith("Key") ? code.slice(3).toLowerCase() : code,
    code,
    ...init,
  });
const inspector = () => screen.queryByRole("dialog", { name: /^Inspector, / });
const status = () =>
  Array.from(document.querySelectorAll('[role="status"]'))
    .map((element) => element.textContent ?? "")
    .join(" | ");
const pressed = (name: string) => screen.getByRole("button", { name }).getAttribute("aria-pressed");
const flush = () =>
  act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 20));
  });

async function clickToInspect(
  title = "Pricing",
  at = { clientX: 300, clientY: 200 },
  init: Record<string, unknown> = {},
) {
  fireEvent.click(nodeOf(title), { ...at, ...init });
  await flush();
}

// ── The tool ──

test("X turns Inspect on and Comment off; C turns it back off, and V, H, a draw tool and a second Esc each leave it", async () => {
  const { region } = await mountApp();
  region.focus();
  key(region, "KeyC");
  assert.equal(pressed("Comment"), "true");
  key(region, "KeyX");
  assert.equal(pressed("Inspect"), "true");
  assert.equal(pressed("Comment"), "false", "Comment is off");
  assert.equal(pressed("Select"), "false", "while inspecting, Select doesn't show as pressed");
  key(region, "KeyC");
  assert.equal(pressed("Inspect"), "false");
  assert.equal(pressed("Comment"), "true");
  for (const [code, init] of [
    ["KeyV", {}],
    ["KeyH", {}],
    ["KeyR", {}],
    ["Escape", {}],
  ] as const) {
    key(region, "KeyX");
    assert.equal(pressed("Inspect"), "true", `on before ${code}`);
    key(region, code, init);
    assert.equal(pressed("Inspect"), "false", `${code} leaves Inspect`);
    key(region, "Escape");
  }
});

test("flag off: no Inspect button, and X does nothing", async () => {
  setup(canvasWith(appFrame()));
  const region = await mount({ designLive: false });
  assert.equal(screen.queryByRole("button", { name: "Inspect" }), null);
  region.focus();
  key(region, "KeyX");
  fireEvent.click(nodeOf("Pricing"), { clientX: 300, clientY: 200 });
  await flush();
  assert.equal(inspector(), null);
});

test("hover posts hover-at once a frame; a click opens the popover with the parsed values, the component and the resolved file:line", async () => {
  const { region, page, calls } = await mountApp();
  region.focus();
  key(region, "KeyX");
  fireEvent.mouseMove(nodeOf("Pricing"), { clientX: 100, clientY: 100 });
  fireEvent.mouseMove(nodeOf("Pricing"), { clientX: 110, clientY: 100 });
  await flush();
  const hovers = page.sent.filter((command) => command.type === "hover-at");
  assert.equal(hovers.length, 1, "one hover-at per animation frame");
  assert.deepEqual([hovers[0]!.x, hovers[0]!.y], [110 * 1.28, 100 * 1.28], "in page pixels");

  await clickToInspect();
  const at = page.sent.find((command) => command.type === "inspect-at")!;
  assert.deepEqual([at.x, at.y], [300 * 1.28, 200 * 1.28]);
  const dialog = await waitFor(() => {
    const found = inspector();
    assert.ok(found);
    return found;
  }, WAIT);
  assert.equal(dialog.getAttribute("aria-label"), "Inspector, PriceCard");
  await waitFor(
    () => assert.ok(within(dialog).getByRole("button", { name: /web\/src\/PriceCard\.tsx:12/u })),
    WAIT,
  );
  assert.deepEqual(
    calls.find((call) => call.channel === "designCanvas:elementSource")?.args,
    ["chat-1", { frameId: "app-1", path: "src/PriceCard.tsx", line: 12 }],
    "main resolves the page's path",
  );
  const text = dialog.textContent ?? "";
  for (const expected of [
    "320 × 200",
    "Inter",
    "16px · 600",
    "24px",
    "24 16 24 16",
    "flex",
    "12px normal",
    "center · space-between",
    "12px",
    "#1a1c1e",
    "#ffffff",
    "in Pricing › App",
  ]) {
    assert.ok(text.includes(expected), `shows ${expected}`);
  }
  assert.deepEqual(
    within(within(dialog).getByRole("list", { name: "Breadcrumb" }))
      .getAllByRole("listitem")
      .map((item) => item.textContent?.replace("› ", "")),
    ["body", "div#root", "main#main", "section.card"],
  );
  assert.ok(status().includes("Inspecting PriceCard"));
});

test("an unresolved source shows the component and 'Source not found in the app's files.'", async () => {
  const { region } = await mountApp(undefined, componentAnswer(), {
    "designCanvas:elementSource": () => null,
  });
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  const dialog = await waitFor(() => {
    assert.ok(inspector()?.textContent?.includes("Source not found in the app's files."));
    return inspector()!;
  }, WAIT);
  assert.equal(dialog.getAttribute("aria-label"), "Inspector, PriceCard");
  assert.equal(
    dialog.textContent?.includes("src/PriceCard.tsx"),
    false,
    "a path main didn't resolve is never shown",
  );
});

test("the popover is a labelled dialog, focus lands on its element summary, Esc closes it and returns focus to the canvas, a second Esc leaves Inspect", async () => {
  const { region } = await mountApp();
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  await waitFor(() => assert.ok(inspector()), WAIT);
  const summary = inspector()!.querySelector("h2")!;
  await waitFor(() => assert.equal(document.activeElement === summary, true), WAIT);
  key(summary, "Escape", { key: "Escape" });
  await waitFor(() => assert.equal(inspector() === null, true), WAIT);
  await flush();
  assert.equal(document.activeElement === region, true, "focus is back on the canvas");
  assert.equal(pressed("Inspect"), "true", "Inspect stays on");
  key(region, "Escape");
  assert.equal(pressed("Inspect"), "false");
});

test("arrow keys step from anywhere in the popover; at an end the button is aria-disabled, keeps focus and announces", async () => {
  const { region, page } = await mountApp();
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  await waitFor(() => assert.ok(inspector()?.querySelector("h2")), WAIT);
  const dialog = inspector()!;
  key(dialog.querySelector("h2")!, "ArrowUp", { key: "ArrowUp" });
  await flush();
  assert.deepEqual(
    page.sent.filter((command) => command.type === "inspect-step").map((command) => command.step),
    ["parent"],
  );

  // The fixture's element has no next sibling.
  const next = within(inspector()!).getByRole("button", { name: "Next element" });
  assert.equal(next.getAttribute("aria-disabled"), "true");
  assert.equal(next.hasAttribute("disabled"), false, "never disabled, so focus stays on it");
  next.focus();
  fireEvent.click(next);
  key(next, "ArrowRight", { key: "ArrowRight" });
  await flush();
  assert.equal(document.activeElement === next, true);
  assert.ok(status().includes("No next element"));
  assert.equal(
    page.sent.filter((command) => command.type === "inspect-step").length,
    1,
    "nothing was asked",
  );
});

test("select a frame, press X, press Enter: the selection survives X and Enter inspects its first element; Enter never enters a frame", async () => {
  const { region, page } = await mountApp();
  fireEvent.click(nodeOf("Pricing"));
  region.focus();
  key(region, "KeyX");
  assert.equal(nodeOf("Pricing").classList.contains("selected"), true, "X keeps the selection");
  key(region, "Enter");
  await flush();
  assert.equal(
    page.sent.some((command) => command.type === "inspect-root"),
    true,
  );
  await waitFor(
    () => assert.equal(inspector()?.getAttribute("aria-label"), "Inspector, PriceCard"),
    WAIT,
  );
  assert.equal(
    document.querySelector('iframe[data-app-frame-id="app-1"]')?.hasAttribute("inert"),
    true,
    "the frame wasn't entered",
  );
});

test("Enter on a frame that isn't live opens the not-live state; a stopped app's frame says Start the app", async () => {
  // Far off screen, so outside the live set.
  setup(canvasWith(appFrame({ id: "app-far", title: "Far", x: 40_000, y: 40_000 }), appFrame()), {
    "designApp:status:get": () => snapshot("stopped"),
  });
  const region = await mount();
  fireEvent.click(nodeOf("Pricing"));
  region.focus();
  key(region, "KeyX");
  key(region, "Enter");
  await waitFor(
    () => assert.ok(inspector()?.textContent?.includes("Start the app to inspect this frame.")),
    WAIT,
  );
  key(region, "Escape");
  await waitFor(() => assert.equal(inspector() === null, true), WAIT);
  await clickToInspect("Far");
  await waitFor(
    () =>
      assert.ok(
        inspector()?.textContent?.includes(
          "This frame isn't live. Zoom in to 25% or more, or bring it into view.",
        ),
      ),
    WAIT,
  );
});

test("Ask Aiden adds one chip and announces; again announces Already in your message", async () => {
  const { region, calls } = await mountApp();
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  await waitFor(
    () => assert.ok(inspector()?.textContent?.includes("web/src/PriceCard.tsx:12")),
    WAIT,
  );
  fireEvent.click(within(inspector()!).getByRole("button", { name: "Ask Aiden" }));
  await waitFor(
    () => assert.ok(status().includes("Added PriceCard on /pricing to your message")),
    WAIT,
  );
  const chips = peekDesignElementChips("chat-1")!;
  assert.equal(chips.chips.length, 1);
  const only = chips.chips[0]!;
  assert.equal(only.kind, "element");
  assert.equal(only.kind === "element" ? only.source : undefined, "web/src/PriceCard.tsx:12");
  assert.equal(only.kind === "element" ? only.route : undefined, "/pricing");
  assert.ok(chips.crops.get(chips.chips[0]!.id), "with a picture of the element");
  assert.ok(calls.some((call) => call.channel === "designCanvas:capture"));
  assert.ok(inspector(), "the popover stays open");
  fireEvent.click(within(inspector()!).getByRole("button", { name: "Ask Aiden" }));
  await waitFor(() => assert.ok(status().includes("Already in your message")), WAIT);
  assert.equal(peekDesignElementChips("chat-1")!.chips.length, 1);
});

test("⇧-click adds a chip without opening the popover", async () => {
  const { region } = await mountApp();
  region.focus();
  key(region, "KeyX");
  await clickToInspect("Pricing", undefined, { shiftKey: true });
  await waitFor(() => assert.equal(peekDesignElementChips("chat-1")?.chips.length, 1), WAIT);
  assert.equal(inspector(), null);
  assert.ok(status().includes("Added PriceCard on /pricing to your message"));
});

test("⇧-click whose page answers after design mode is confirmed off adds nothing, and says and counts nothing", async () => {
  let held: Command | undefined;
  const answer = componentAnswer();
  const { region, page, calls } = await mountApp(undefined, (command) => {
    if (command.type !== "inspect-at") return answer(command);
    held = command;
    return undefined;
  });
  region.focus();
  key(region, "KeyX");
  await clickToInspect("Pricing", undefined, { shiftKey: true });
  assert.ok(held, "the page was asked");
  act(() => clearDesignElementChips("chat-1"));
  const reply = answer(held!) as Record<string, unknown>;
  await act(async () => {
    window.dispatchEvent(
      new window.MessageEvent("message", {
        data: { ...reply, type: `aiden-app:${reply.type as string}` },
        source: page.guest as unknown as Window,
        origin: ORIGIN,
      }),
    );
    await new Promise((resolve) => setTimeout(resolve, 50));
  });
  assert.equal(peekDesignElementChips("chat-1"), null);
  assert.ok(!status().includes("to your message"));
  assert.equal(pointUses(calls).filter(([, action]) => action === "ask").length, 0);
});

test("Copy reference writes the one-line reference", async () => {
  const written: string[] = [];
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText: async (value: string) => void written.push(value) },
  });
  const { region } = await mountApp();
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  await waitFor(
    () => assert.ok(inspector()?.textContent?.includes("web/src/PriceCard.tsx:12")),
    WAIT,
  );
  fireEvent.click(within(inspector()!).getByRole("button", { name: "Copy reference" }));
  await flush();
  assert.deepEqual(written, [
    "PriceCard · web/src/PriceCard.tsx:12 · #main > section:nth-of-type(2) · /pricing at 1280×800",
  ]);
});

test("the page reloads under the popover: the late reply is dropped and the popover closes, focus back on the canvas", async () => {
  const { region, page, answerWith } = await mountApp();
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  await waitFor(() => assert.ok(inspector()), WAIT);
  answerWith(() => null);
  key(inspector()!.querySelector("h2")!, "ArrowUp", { key: "ArrowUp" });
  act(() => {
    window.dispatchEvent(
      new window.MessageEvent("message", {
        data: { type: "aiden-app:ready" },
        source: page.guest as unknown as Window,
        origin: ORIGIN,
      }),
    );
  });
  await waitFor(() => assert.equal(inspector() === null, true), WAIT);
  await flush();
  assert.equal(document.activeElement === region, true);
});

test("the frame is removed while the popover is open: it closes without throwing", async () => {
  const { region } = await mountApp();
  region.focus();
  key(region, "KeyX");
  fireEvent.click(nodeOf("Pricing"));
  await waitFor(() => assert.ok(inspector()), WAIT);
  region.focus();
  key(region, "Delete", { key: "Delete" });
  await waitFor(() => assert.equal(inspector() === null, true), WAIT);
});

test("no reply in 2 s to a step: the popover stays on the current element, says 'The page didn't answer.' and Try again retries", async () => {
  const { region, page, answerWith } = await mountApp();
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  await waitFor(
    () => assert.equal(inspector()?.getAttribute("aria-label"), "Inspector, PriceCard"),
    WAIT,
  );
  answerWith(() => null);
  fireEvent.click(within(inspector()!).getByRole("button", { name: "Parent" }));
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, INSPECT_REPLY_TIMEOUT_MS + 100));
  });
  assert.ok(inspector()?.textContent?.includes("The page didn't answer."));
  assert.equal(
    inspector()?.getAttribute("aria-label"),
    "Inspector, PriceCard",
    "still on the element",
  );
  assert.ok(status().includes("The page didn't answer."));
  answerWith(componentAnswer({ source: { component: "PricingSection", owners: [] } }));
  fireEvent.click(within(inspector()!).getByRole("button", { name: "Try again" }));
  await waitFor(
    () => assert.equal(inspector()?.getAttribute("aria-label"), "Inspector, PricingSection"),
    WAIT,
  );
  assert.equal(page.sent.filter((command) => command.type === "inspect-step").length, 2);
});

test("no reply in 2 s to the first inspect: the heading names the frame, not 'Inspecting…', above the page didn't answer", async () => {
  const { region } = await mountApp(undefined, () => null);
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  assert.ok(inspector()?.textContent?.includes("Inspecting…"), "while it waits");
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, INSPECT_REPLY_TIMEOUT_MS + 100));
  });
  const heading = within(inspector()!).getByRole("heading");
  assert.equal(heading.textContent, "Pricing");
  assert.ok(inspector()?.textContent?.includes("The page didn't answer."));
});

test("⇧-click on empty page space says there's nothing to inspect; on a live frame's header it says nothing and adds nothing", async () => {
  const empty: Answer = (command) =>
    command.type === "inspect-at"
      ? { type: "inspected", requestId: command.requestId, element: null }
      : undefined;
  const { region, page } = await mountApp(undefined, empty);
  region.focus();
  key(region, "KeyX");
  await clickToInspect("Pricing", undefined, { shiftKey: true });
  await waitFor(() => assert.ok(status().includes("Nothing to inspect there.")), WAIT);
  assert.ok(!status().includes("The page didn't answer."));
  const asked = page.sent.filter((command) => command.type === "inspect-at").length;
  // Above the page: the frame's header.
  await clickToInspect("Pricing", { clientX: 300, clientY: -6 }, { shiftKey: true });
  assert.ok(!status().includes("Start the app"), "a live frame isn't called stopped");
  assert.equal(
    page.sent.filter((command) => command.type === "inspect-at").length,
    asked,
    "the page isn't asked",
  );
  assert.equal(peekDesignElementChips("chat-1"), null);
});

test("hiding the canvas behind the Chat pane closes the inspector, its outline and its measure, so Esc in Chat isn't taken", async () => {
  const { region } = await mountApp();
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  await waitFor(
    () => assert.equal(inspector()?.getAttribute("aria-label"), "Inspector, PriceCard"),
    WAIT,
  );
  assert.ok(document.querySelector("[data-design-inspect-outline]"));
  act(() => setRegionHidden(true));
  await flush();
  assert.equal(inspector(), null);
  assert.equal(document.querySelector("[data-design-inspect-outline]"), null);
  act(() => setRegionHidden(false));
  await flush();
  assert.equal(pressed("Inspect"), "true", "Inspect is still on when the canvas comes back");
  assert.equal(inspector(), null);
});

test("the outline follows the element when the canvas moves without a pan or zoom: a window resize or the divider", async () => {
  const { region } = await mountApp();
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  await waitFor(
    () => assert.equal(inspector()?.getAttribute("aria-label"), "Inspector, PriceCard"),
    WAIT,
  );
  const outline = () => document.querySelector<HTMLElement>("[data-design-inspect-outline]")!;
  const before = Number.parseFloat(outline().style.left);
  // The whole canvas now sits 100 px further right, as after dragging the divider.
  window.HTMLElement.prototype.getBoundingClientRect = function () {
    return {
      x: 100,
      y: 0,
      top: 0,
      left: 100,
      width: 1000,
      height: 800,
      right: 1100,
      bottom: 800,
      toJSON: () => ({}),
    } as DOMRect;
  };
  act(() => {
    window.dispatchEvent(new window.Event("resize"));
  });
  await flush();
  assert.equal(Number.parseFloat(outline().style.left), before + 100);
});

test("a source main couldn't name is asked again after a hot update, not served from the cache", async () => {
  let named = false;
  const { region, page, calls } = await mountApp(undefined, componentAnswer(), {
    "designCanvas:elementSource": (_chatId, request) =>
      named
        ? { path: `web/${(request as { path: string }).path}`, line: 12 }
        : { error: "not-found" },
  });
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  await waitFor(
    () => assert.ok(inspector()?.textContent?.includes("Source not found in the app's files.")),
    WAIT,
  );
  // The file appears with an edit, which the page reports as a hot update.
  named = true;
  act(() => {
    window.dispatchEvent(
      new window.MessageEvent("message", {
        data: { type: "aiden-app:hmr" },
        source: page.guest as unknown as Window,
        origin: ORIGIN,
      }),
    );
  });
  await clickToInspect();
  await waitFor(
    () =>
      assert.ok(within(inspector()!).getByRole("button", { name: /web\/src\/PriceCard\.tsx:12/u })),
    WAIT,
  );
  assert.equal(calls.filter((call) => call.channel === "designCanvas:elementSource").length, 2);
});

test("the app stopping under an open inspector closes it, rather than outlining the whole frame", async () => {
  const { region } = await mountApp();
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  await waitFor(
    () => assert.equal(inspector()?.getAttribute("aria-label"), "Inspector, PriceCard"),
    WAIT,
  );
  act(() => emitBotTestNotification("designApp:status", snapshot("stopped")));
  await waitFor(() => assert.equal(inspector(), null), WAIT);
  assert.equal(document.querySelector("[data-design-inspect-outline]"), null);
});

test("the app stopping while the first inspect is still waiting closes it, rather than leaving a Try again that can't work", async () => {
  const { region } = await mountApp(undefined, () => null);
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  assert.ok(inspector()?.textContent?.includes("Inspecting…"), "waiting for the page");
  act(() => emitBotTestNotification("designApp:status", snapshot("stopped")));
  await waitFor(() => assert.equal(inspector(), null), WAIT);
});

test("on a scrolled page the outline and popover anchor to the element, not the scroll offset; a scroll from before Inspect counts", async () => {
  const { region, page } = await mountApp();
  // The page scrolled before Inspect was turned on.
  act(() => {
    window.dispatchEvent(
      new window.MessageEvent("message", {
        data: { type: "aiden-app:scroll", x: 0, y: 100 },
        source: page.guest as unknown as Window,
        origin: ORIGIN,
      }),
    );
  });
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  await waitFor(() => assert.ok(document.querySelector("[data-design-inspect-outline]")), WAIT);
  const outline = document.querySelector<HTMLElement>("[data-design-inspect-outline]")!;
  // Document y 120 with the page scrolled 100: 20 page px, 15.625 screen px, below the frame's top.
  assert.equal(outline.style.top, "15.625px");
  assert.equal(outline.style.left, "31.25px");
  act(() => {
    window.dispatchEvent(
      new window.MessageEvent("message", {
        data: { type: "aiden-app:scroll", x: 0, y: 0 },
        source: page.guest as unknown as Window,
        origin: ORIGIN,
      }),
    );
  });
  await waitFor(
    () =>
      assert.equal(
        document.querySelector<HTMLElement>("[data-design-inspect-outline]")!.style.top,
        "93.75px",
      ),
    WAIT,
  );
});

test("a page frame inspects through its own listener", async () => {
  const file: DesignFrame = {
    id: "page-1f",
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
  setup(canvasWith(file), {
    "designCanvas:elementSource": (_chatId, request) => ({
      path: (request as { path: string }).path,
    }),
  });
  const region = await mount();
  const iframe = await waitFor(() => {
    const element = document.querySelector<HTMLIFrameElement>('iframe[data-frame-id="page-1f"]');
    assert.ok(element);
    return element;
  }, WAIT);
  standIn(
    iframe,
    "aiden-design:",
    () => (command) =>
      command.type === "inspect-at"
        ? {
            type: "inspected",
            requestId: command.requestId,
            element: rawInspected({
              tag: "h1",
              source: { owners: [], path: "design/hero.html", line: 4 },
            }),
          }
        : undefined,
  );
  region.focus();
  key(region, "KeyX");
  await clickToInspect("Hero");
  await waitFor(() => assert.equal(inspector()?.getAttribute("aria-label"), "Inspector, h1"), WAIT);
  await waitFor(() => assert.ok(inspector()?.textContent?.includes("design/hero.html")), WAIT);
});

test("closing after the person moved focus to the composer leaves focus there", async () => {
  const { region } = await mountApp(undefined, undefined, {}, { composer: true });
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  await waitFor(() => assert.ok(inspector()), WAIT);
  const composer = screen.getByRole("textbox", { name: "Composer" });
  composer.focus();
  key(composer, "Escape");
  await waitFor(() => assert.equal(inspector() === null, true), WAIT);
  await flush();
  assert.equal(document.activeElement === composer, true);
});

test("Comment in the inspector opens the comment box on this element, with focus in its textarea", async () => {
  const { region } = await mountApp();
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  await waitFor(() => assert.ok(inspector()?.querySelector("h2")), WAIT);
  fireEvent.click(within(inspector()!).getByRole("button", { name: "Comment" }));
  await waitFor(() => assert.equal(inspector() === null, true), WAIT);
  await flush();
  assert.equal(pressed("Comment"), "true");
  assert.equal(pressed("Inspect"), "false");
  const box = screen.getByRole("dialog", { name: "New comment" });
  assert.equal(
    document.activeElement === within(box).getByRole("textbox", { name: "Comment" }),
    true,
  );
  assert.ok(box.textContent?.includes("Pricing › section"));
});

test("clicking a toolbar button while the popover is open leaves focus on that button", async () => {
  const { region } = await mountApp();
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  await waitFor(() => assert.ok(inspector()), WAIT);
  const select = screen.getByRole("button", { name: "Select" });
  select.focus();
  fireEvent.click(select);
  await waitFor(() => assert.equal(inspector() === null, true), WAIT);
  await flush();
  assert.equal(document.activeElement === select, true);
});

test("frames can't be dragged while inspecting, and can again after", async () => {
  const { region } = await mountApp();
  // React Flow only starts a drag on a node it marks draggable.
  assert.equal(nodeOf("Pricing").classList.contains("draggable"), true, "draggable with Select");
  region.focus();
  key(region, "KeyX");
  await flush();
  assert.equal(nodeOf("Pricing").classList.contains("draggable"), false, "not while inspecting");
  key(region, "KeyV");
  await flush();
  assert.equal(nodeOf("Pricing").classList.contains("draggable"), true);
});

test("Comment from the inspector on a phone-width app frame places the pin on the element, with its resolved source", async () => {
  const phone = appFrame({ viewport: { width: 390, height: 844 }, w: 195, h: 458 });
  const { region, calls } = await mountApp(
    canvasWith(phone),
    componentAnswer({ rect: { x: 20, y: 600, w: 350, h: 40 } }),
  );
  region.focus();
  key(region, "KeyX");
  await clickToInspect("Pricing", { clientX: 100, clientY: 100 });
  await waitFor(
    () => assert.ok(inspector()?.textContent?.includes("web/src/PriceCard.tsx:12")),
    WAIT,
  );
  fireEvent.click(within(inspector()!).getByRole("button", { name: "Comment" }));
  const box = await screen.findByRole("dialog", { name: "New comment" }, WAIT);
  fireEvent.change(within(box).getByRole("textbox", { name: "Comment" }), {
    target: { value: "Tighter" },
  });
  fireEvent.click(within(box).getByRole("button", { name: "Save" }));
  const saved = await waitFor(() => {
    const saves = calls.filter((call) => call.channel === "designCanvas:save");
    const doc = saves[saves.length - 1]?.args[1] as DesignCanvas | undefined;
    assert.equal(doc?.comments.length, 1);
    return doc!.comments[0]!;
  }, WAIT);
  // The element's top centre (195, 600) at half size, below the 36-unit header: not at a 1280-wide page's scale.
  assert.deepEqual([saved.x, saved.y], [97.5, 336]);
  assert.ok(saved.x >= 0 && saved.x <= phone.w && saved.y >= 0 && saved.y <= phone.h);
  assert.equal(saved.anchor?.sourcePath, "web/src/PriceCard.tsx:12");
  assert.equal(saved.anchor?.selector, "#main > section:nth-of-type(2)");
});

// ── design_point_used (S127) ──

const pointUses = (calls: BotTestIpcCall[]) =>
  calls
    .filter((call) => call.channel === "designCanvas:pointUsed")
    .map((call) => [call.args[0], (call.args[1] as { action: string }).action]);

test("three clicks in one Inspect activation send one inspect; the next activation sends another", async () => {
  const { region, calls } = await mountApp();
  region.focus();
  key(region, "KeyX");
  for (let click = 0; click < 3; click += 1) {
    await clickToInspect();
    await waitFor(() => assert.ok(inspector()?.querySelector("h2")), WAIT);
  }
  assert.deepEqual(pointUses(calls), [["chat-1", "inspect"]]);
  key(inspector()!, "Escape");
  await waitFor(() => assert.equal(inspector(), null), WAIT);
  key(region, "Escape");
  assert.equal(pressed("Inspect"), "false");
  key(region, "KeyX");
  await flush();
  assert.deepEqual(pointUses(calls), [["chat-1", "inspect"]], "turning it on is not a use");
  await clickToInspect();
  await waitFor(() => assert.ok(inspector()?.querySelector("h2")), WAIT);
  assert.deepEqual(pointUses(calls), [
    ["chat-1", "inspect"],
    ["chat-1", "inspect"],
  ]);
});

test("each added chip sends ask; an already or full answer doesn't", async () => {
  const { region, calls } = await mountApp();
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  await waitFor(
    () => assert.ok(inspector()?.textContent?.includes("web/src/PriceCard.tsx:12")),
    WAIT,
  );
  fireEvent.click(within(inspector()!).getByRole("button", { name: "Ask Aiden" }));
  await waitFor(() => assert.ok(status().includes("to your message")), WAIT);
  fireEvent.click(within(inspector()!).getByRole("button", { name: "Ask Aiden" }));
  await waitFor(() => assert.ok(status().includes("Already in your message")), WAIT);
  assert.deepEqual(pointUses(calls).filter(([, action]) => action === "ask").length, 1);
  // Fill the message to 8 with other elements: the next add is full.
  clearDesignElementChips("chat-1");
  for (let index = 0; index < 8; index += 1) {
    addDesignElementChip("chat-1", "workspace-1", {
      kind: "element",
      id: `c${index}`,
      frameId: "app-1",
      frameTitle: "Pricing",
      frameKind: "app",
      look: "light",
      owners: [],
      selector: `#other-${index}`,
      tag: "div",
      crumbs: [],
    } as never);
  }
  fireEvent.click(within(inspector()!).getByRole("button", { name: "Ask Aiden" }));
  await waitFor(() => assert.ok(status().includes("already has 8 elements")), WAIT);
  assert.deepEqual(pointUses(calls).filter(([, action]) => action === "ask").length, 1);
});

test("a duplicate or a 9th element is refused before any picture is taken, and the 9th says so in a toast", async () => {
  render(<Toaster />);
  const { region, calls } = await mountApp();
  const captures = () => calls.filter((call) => call.channel === "designCanvas:capture").length;
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  await waitFor(
    () => assert.ok(inspector()?.textContent?.includes("web/src/PriceCard.tsx:12")),
    WAIT,
  );
  fireEvent.click(within(inspector()!).getByRole("button", { name: "Ask Aiden" }));
  await waitFor(() => assert.ok(status().includes("to your message")), WAIT);
  assert.equal(captures(), 1);
  fireEvent.click(within(inspector()!).getByRole("button", { name: "Ask Aiden" }));
  await waitFor(() => assert.ok(status().includes("Already in your message")), WAIT);
  assert.equal(captures(), 1, "the duplicate took no picture");
  act(() => {
    clearDesignElementChips("chat-1");
    for (let index = 0; index < 8; index += 1) {
      addDesignElementChip("chat-1", "workspace-1", {
        kind: "element",
        id: `c${index}`,
        frameId: "app-1",
        frameTitle: "Pricing",
        frameKind: "app",
        look: "light",
        owners: [],
        selector: `#other-${index}`,
        tag: "div",
      } as never);
    }
  });
  fireEvent.click(within(inspector()!).getByRole("button", { name: "Ask Aiden" }));
  assert.ok(
    await screen.findByText("Your message already has 8 elements. Remove one to add another."),
    "a toast a sighted person sees",
  );
  assert.equal(captures(), 1, "the 9th took no picture");
});

test("design mode going off while Ask Aiden takes its picture: no chip comes back, and nothing is said or counted", async () => {
  let release: (() => void) | undefined;
  const { region, calls } = await mountApp(undefined, componentAnswer(), {
    "designCanvas:capture": () =>
      new Promise(
        (resolve) => (release = () => resolve({ dataUrl: "data:image/png;base64,iVBORw0KGgo=" })),
      ),
  });
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  await waitFor(
    () => assert.ok(inspector()?.textContent?.includes("web/src/PriceCard.tsx:12")),
    WAIT,
  );
  fireEvent.click(within(inspector()!).getByRole("button", { name: "Ask Aiden" }));
  for (let index = 0; index < 20 && !release; index += 1) await flush();
  assert.ok(release, "the picture is being taken");
  act(() => clearDesignElementChips("chat-1"));
  await act(async () => {
    release!();
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
  assert.equal(peekDesignElementChips("chat-1"), null);
  assert.ok(!status().includes("to your message"));
  assert.equal(pointUses(calls).filter(([, action]) => action === "ask").length, 0);
});

test("a comment saved from the inspector's Comment sends comment; a cancelled draft or one from the C tool doesn't", async () => {
  const { region, calls } = await mountApp();
  const commentFromInspector = async () => {
    region.focus();
    key(region, "KeyX");
    await clickToInspect();
    await waitFor(() => assert.ok(inspector()?.querySelector("h2")), WAIT);
    fireEvent.click(within(inspector()!).getByRole("button", { name: "Comment" }));
    return screen.findByRole("dialog", { name: "New comment" }, WAIT);
  };
  const comments = () => pointUses(calls).filter(([, action]) => action === "comment").length;
  // Cancelled.
  let box = await commentFromInspector();
  fireEvent.keyDown(within(box).getByRole("textbox", { name: "Comment" }), {
    key: "Escape",
    code: "Escape",
  });
  await waitFor(
    () => assert.equal(screen.queryByRole("dialog", { name: "New comment" }), null),
    WAIT,
  );
  assert.equal(comments(), 0);
  // Saved.
  box = await commentFromInspector();
  fireEvent.change(within(box).getByRole("textbox", { name: "Comment" }), {
    target: { value: "Tighter" },
  });
  fireEvent.click(within(box).getByRole("button", { name: "Save" }));
  await waitFor(() => assert.equal(comments(), 1), WAIT);
  // The C tool's own draft.
  region.focus();
  key(region, "Escape");
  key(region, "KeyC");
  fireEvent.click(nodeOf("Pricing"), { clientX: 200, clientY: 300 });
  box = await screen.findByRole("dialog", { name: "New comment" }, WAIT);
  fireEvent.change(within(box).getByRole("textbox", { name: "Comment" }), {
    target: { value: "Bigger" },
  });
  fireEvent.click(within(box).getByRole("button", { name: "Save" }));
  await waitFor(
    () => assert.equal(screen.queryByRole("dialog", { name: "New comment" }), null),
    WAIT,
  );
  await flush();
  assert.equal(comments(), 1);
});

// ── Measure (S121) ──

/** The page's answers, with `measure-at` answered from what the test points at. */
function measuringAnswer(at: {
  target: { x: number; y: number; w: number; h: number } | null;
  contains: boolean;
}): Answer {
  const inspect = componentAnswer();
  return (command) =>
    command.type === "measure-at"
      ? {
          type: "measured",
          requestId: command.requestId,
          target: at.target,
          contains: at.contains,
          ...(at.target
            ? {
                element: {
                  selector: "#main > section:nth-of-type(3)",
                  tag: "section",
                  text: "Team plan",
                },
              }
            : {}),
        }
      : inspect(command);
}

async function openForMeasure(options: { composer?: boolean; doc?: DesignCanvas } = {}) {
  const at: { target: { x: number; y: number; w: number; h: number } | null; contains: boolean } = {
    target: null,
    contains: false,
  };
  const mounted = await mountApp(
    options.doc,
    measuringAnswer(at),
    {},
    { composer: options.composer ?? false },
  );
  mounted.region.focus();
  key(mounted.region, "KeyX");
  await clickToInspect();
  await waitFor(() => assert.ok(inspector()?.querySelector("dl")), WAIT);
  const summary = inspector()!.querySelector("h2")!;
  await waitFor(() => assert.equal(document.activeElement === summary, true), WAIT);
  return { ...mounted, at, summary };
}

const alt = (
  target: Element | Window,
  type: "keyDown" | "keyUp",
  init: Record<string, unknown> = {},
) =>
  // fireEvent returns false when the event was default-prevented.
  !fireEvent[type](target, { key: "Alt", code: "AltLeft", altKey: type === "keyDown", ...init });
const measures = (page: { sent: Command[] }) =>
  page.sent.filter((command) => command.type === "measure-at");
const labels = () =>
  Array.from(document.querySelectorAll("[data-design-measure] [data-measure-label]"))
    .map((label) => label.textContent)
    .sort();
const overlay = () => document.querySelector("[data-design-measure]");
async function moveWithAlt(title: string, at = { clientX: 400, clientY: 300 }, altKey = true) {
  fireEvent.mouseMove(nodeOf(title), { ...at, altKey });
  await flush();
}

test("holding ⌥ over a sibling draws the horizontal and vertical gaps in page pixels", async () => {
  const { summary, page, at } = await openForMeasure();
  at.target = { x: 410, y: 350, w: 100, h: 100 };
  assert.equal(alt(summary, "keyDown"), true, "the bare Alt is default-prevented");
  await moveWithAlt("Pricing");
  const sent = measures(page);
  assert.equal(sent.length, 1);
  assert.deepEqual([sent[0]!.x, sent[0]!.y], [400 * 1.28, 300 * 1.28]);
  await waitFor(() => assert.deepEqual(labels(), ["30", "50"]), WAIT);
  assert.equal(
    overlay()?.getAttribute("aria-hidden"),
    "true",
    "decorative: the numbers are in the popover",
  );
});

test("a target panned past the canvas's edge is drawn only inside the canvas, never over the Chat pane", async () => {
  const { summary, at } = await openForMeasure();
  // Mostly left of the 1000 × 800 canvas region.
  at.target = { x: -400, y: 350, w: 200, h: 100 };
  alt(summary, "keyDown");
  await moveWithAlt("Pricing");
  await waitFor(() => assert.ok(labels().length > 0), WAIT);
  const painted = Array.from(overlay()!.querySelectorAll<HTMLElement>(":scope > div"));
  assert.ok(painted.length > 0);
  for (const piece of painted) {
    const left = Number.parseFloat(piece.style.left);
    const top = Number.parseFloat(piece.style.top);
    const right = left + Number.parseFloat(piece.style.width);
    const bottom = top + Number.parseFloat(piece.style.height);
    assert.ok(
      left >= 0 && top >= 0 && right <= 1000 && bottom <= 800,
      `inside the canvas: ${left},${top} → ${right},${bottom}`,
    );
  }
});

test("over the parent it draws four edge distances", async () => {
  const { summary, at } = await openForMeasure();
  at.target = { x: 16, y: 96, w: 368, h: 260 };
  at.contains = true;
  alt(summary, "keyDown");
  await moveWithAlt("Pricing");
  await waitFor(() => assert.deepEqual(labels(), ["24", "24", "24", "36"]), WAIT);
});

test("releasing ⌥, leaving the frame or closing the popover clears it", async () => {
  const { summary, at } = await openForMeasure();
  at.target = { x: 410, y: 350, w: 100, h: 100 };
  const draw = async () => {
    alt(document.activeElement ?? summary, "keyDown");
    await moveWithAlt("Pricing");
    await waitFor(() => assert.ok(overlay()), WAIT);
  };
  await draw();
  assert.equal(alt(summary, "keyUp"), true, "the bare Alt keyup is default-prevented too");
  await flush();
  assert.equal(overlay(), null, "released");
  await draw();
  fireEvent.mouseLeave(nodeOf("Pricing"));
  await flush();
  assert.equal(overlay(), null, "left the frame");
  await draw();
  key(summary, "Escape", { key: "Escape" });
  await waitFor(() => assert.equal(inspector() === null, true), WAIT);
  assert.equal(overlay(), null, "closed");
});

test("over another frame nothing is drawn and nothing is posted to it", async () => {
  const file: DesignFrame = {
    id: "page-2",
    kind: "file",
    title: "Hero",
    x: 700,
    y: 0,
    w: 280,
    h: 200,
    path: "design/hero.html",
    designWidth: 1280,
    pageId: "page-1",
    createdBy: "aiden",
  };
  const { summary, at, page } = await openForMeasure({ doc: canvasWith(appFrame(), file) });
  at.target = { x: 410, y: 350, w: 100, h: 100 };
  const hero = standIn(
    document.querySelector<HTMLIFrameElement>('iframe[data-frame-id="page-2"]')!,
    "aiden-design:",
    () => () => undefined,
  );
  alt(summary, "keyDown");
  await moveWithAlt("Hero", { clientX: 800, clientY: 100 });
  await flush();
  assert.equal(measures(hero).length, 0);
  assert.equal(measures(page).length, 0);
  assert.equal(overlay(), null);
});

test("the popover's To parent row reads the four numbers with px; an overflowing child shows a minus; body has no row", async () => {
  const { answerWith, page } = await openForMeasure();
  const row = () => {
    const name = Array.from(inspector()!.querySelectorAll("dt")).find(
      (dt) => dt.textContent === "To parent",
    );
    return name ? name.nextElementSibling?.textContent : null;
  };
  assert.equal(row(), "top 24 px, right 24 px, bottom 24 px, left 24 px");
  answerWith(componentAnswer({ rect: { x: 0, y: 120, w: 400, h: 200 } }));
  fireEvent.click(within(inspector()!).getByRole("button", { name: "First child" }));
  await waitFor(
    () => assert.equal(row(), "top 24 px, right −16 px, bottom 24 px, left −16 px"),
    WAIT,
  );
  answerWith(componentAnswer({ tag: "body", parentRect: undefined, source: undefined }));
  fireEvent.click(within(inspector()!).getByRole("button", { name: "Parent" }));
  await waitFor(
    () => assert.equal(inspector()?.getAttribute("aria-label"), "Inspector, body"),
    WAIT,
  );
  assert.equal(row(), null);
  assert.equal(page.sent.filter((command) => command.type === "inspect-step").length, 2);
});

test("bare Alt on window is default-prevented only while the popover is open: not before, not after it closes, Inspect turns off or the canvas unmounts", async () => {
  const { region, summary } = await openForMeasure();
  assert.equal(alt(summary, "keyDown"), true);
  assert.equal(alt(summary, "keyUp"), true);
  key(summary, "Escape", { key: "Escape" });
  await waitFor(() => assert.equal(inspector() === null, true), WAIT);
  assert.equal(alt(window, "keyDown"), false, "closed");
  assert.equal(alt(window, "keyUp"), false);

  await clickToInspect();
  await waitFor(() => assert.ok(inspector()), WAIT);
  assert.equal(alt(window, "keyDown"), true, "open again");
  // Focus moving to the canvas closes the popover, then V turns Inspect off.
  region.focus();
  await flush();
  key(region, "KeyV");
  await flush();
  assert.equal(pressed("Inspect"), "false");
  assert.equal(alt(window, "keyDown"), false, "Inspect is off");

  key(region, "KeyX");
  await clickToInspect();
  await waitFor(() => assert.ok(inspector()), WAIT);
  assert.equal(alt(window, "keyDown"), true);
  cleanup();
  assert.equal(alt(window, "keyDown"), false, "unmounted");
});

test("a bare Alt from the composer textarea is neither default-prevented nor tracked", async () => {
  const { page, at } = await openForMeasure({ composer: true });
  at.target = { x: 410, y: 350, w: 100, h: 100 };
  const composer = screen.getByRole("textbox", { name: "Composer" });
  composer.focus();
  assert.equal(alt(composer, "keyDown"), false);
  await moveWithAlt("Pricing");
  assert.equal(measures(page).length, 0);
  assert.equal(alt(composer, "keyUp"), false);
});

test("with the canvas inert behind the stacked Chat pane, a bare Alt is neither default-prevented nor tracked", async () => {
  const { region, page, at } = await openForMeasure();
  at.target = { x: 410, y: 350, w: 100, h: 100 };
  region.parentElement!.setAttribute("inert", "");
  try {
    assert.equal(alt(window, "keyDown"), false);
    await moveWithAlt("Pricing");
    assert.equal(measures(page).length, 0);
  } finally {
    region.parentElement!.removeAttribute("inert");
  }
});

test("with a dialog or menu open, Alt does nothing to measure", async () => {
  const { summary, page, at } = await openForMeasure();
  at.target = { x: 410, y: 350, w: 100, h: 100 };
  for (const kind of ["modal", "menu"] as const) {
    const layer = openLayer(kind);
    try {
      assert.equal(alt(summary, "keyDown"), false, kind);
      await moveWithAlt("Pricing");
      assert.equal(measures(page).length, 0, kind);
    } finally {
      layer.close();
    }
  }
});

test("Alt with Ctrl, Meta or Shift held isn't default-prevented", async () => {
  const { summary } = await openForMeasure();
  for (const held of ["ctrlKey", "metaKey", "shiftKey"]) {
    assert.equal(alt(summary, "keyDown", { [held]: true }), false, held);
    assert.equal(alt(summary, "keyUp", { [held]: true }), false, held);
  }
});

test("⌥ never sticks: a window blur, or a keyup a guard skipped, clears it", async () => {
  const { summary, page, at } = await openForMeasure();
  at.target = { x: 410, y: 350, w: 100, h: 100 };
  alt(summary, "keyDown");
  act(() => {
    window.dispatchEvent(new window.Event("blur"));
  });
  await moveWithAlt("Pricing");
  assert.equal(measures(page).length, 0, "blur");

  // A menu opened while ⌥ was held: its keyup isn't prevented, but still lets go.
  alt(summary, "keyDown");
  const menu = openLayer("menu");
  try {
    assert.equal(alt(summary, "keyUp"), false);
  } finally {
    menu.close();
  }
  await moveWithAlt("Pricing");
  assert.equal(measures(page).length, 0, "released under a menu");
  assert.ok(inspector(), "the popover stayed open throughout");
});

// ── Phase 4b (S163, S171, S189): Edit text on a live app frame ──

/** The page's answers for an editable element: it inspects as editable and answers edit-begin with edit-start. */
function editableAnswer(): Answer {
  const inspect = componentAnswer({
    editable: true,
    tag: "p",
    text: "Ship faster",
    selector: "#tagline",
  });
  return (command) =>
    command.type === "edit-begin"
      ? {
          type: "edit-start",
          requestId: command.requestId,
          element: {
            selector: "#tagline",
            text: "Ship faster",
            tag: "p",
            rect: { x: 0, y: 0, w: 100, h: 20 },
          },
        }
      : inspect(command);
}

function pageSays(guest: unknown, message: Record<string, unknown>) {
  act(() => {
    window.dispatchEvent(
      new window.MessageEvent("message", {
        data: { ...message, type: `aiden-app:${message.type as string}` },
        source: guest as Window,
        origin: ORIGIN,
      }),
    );
  });
}

const appIframe = () =>
  document.querySelector<HTMLIFrameElement>('iframe[data-app-frame-id="app-1"]')!;

async function inspectEditable(options: { composer?: boolean } = {}) {
  const mounted = await mountApp(undefined, editableAnswer(), {}, options);
  mounted.region.focus();
  key(mounted.region, "KeyX");
  await clickToInspect();
  await waitFor(
    () => assert.ok(inspector()?.textContent?.includes("web/src/PriceCard.tsx:12")),
    WAIT,
  );
  return mounted;
}

async function editTextOn(mounted: Awaited<ReturnType<typeof inspectEditable>>) {
  fireEvent.click(within(inspector()!).getByRole("button", { name: "Edit text" }));
  const begin = await waitFor(() => {
    const found = mounted.page.sent.find((command) => command.type === "edit-begin");
    assert.ok(found);
    return found;
  }, WAIT);
  await flush();
  return begin.requestId!;
}

test("4b: Edit text shows only for an editable element on an app frame; a non-editable one and an editable heading on a file frame show none", async () => {
  const mounted = await inspectEditable();
  assert.ok(within(inspector()!).getByRole("button", { name: "Edit text" }));
  mounted.answerWith(componentAnswer());
  key(inspector()!, "ArrowUp");
  await waitFor(() => assert.equal(inspector()?.textContent?.includes("Edit text"), false), WAIT);
  cleanup();

  const file: DesignFrame = {
    id: "page-1f",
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
  setup(canvasWith(file));
  const region = await mount();
  const iframe = await waitFor(() => {
    const element = document.querySelector<HTMLIFrameElement>('iframe[data-frame-id="page-1f"]');
    assert.ok(element);
    return element;
  }, WAIT);
  standIn(
    iframe,
    "aiden-design:",
    () => (command) =>
      command.type === "inspect-at"
        ? {
            type: "inspected",
            requestId: command.requestId,
            element: rawInspected({ tag: "h1", editable: true }),
          }
        : undefined,
  );
  region.focus();
  key(region, "KeyX");
  await clickToInspect("Hero");
  await waitFor(() => assert.equal(inspector()?.getAttribute("aria-label"), "Inspector, h1"), WAIT);
  assert.equal(within(inspector()!).queryByRole("button", { name: "Edit text" }), null);
});

test("4b: Edit text closes the popover, turns Inspect off, enters the frame and posts edit-begin once the iframe isn't inert, with no inspect-clear and no canvas refocus", async () => {
  const mounted = await inspectEditable();
  const clearsBefore = mounted.page.sent.filter(
    (command) => command.type === "inspect-clear",
  ).length;
  let inertAtBegin: boolean | null = null;
  const answer = editableAnswer();
  mounted.answerWith((command) => {
    if (command.type === "edit-begin") inertAtBegin = appIframe().hasAttribute("inert");
    return answer(command);
  });
  await editTextOn(mounted);
  assert.equal(inspector(), null);
  assert.equal(pressed("Inspect"), "false");
  assert.equal(inertAtBegin, false, "edit-begin waits for the entered frame");
  assert.equal(
    mounted.page.sent.filter((command) => command.type === "inspect-clear").length,
    clearsBefore,
    "the page keeps its selection",
  );
  assert.equal(
    document.activeElement === appIframe(),
    true,
    "the frame has the keyboard, not the canvas",
  );
});

test("4b: a plain edit-end adds a text-edit chip with its changes, leaves the frame, focuses the canvas and announces", async () => {
  const mounted = await inspectEditable();
  const requestId = await editTextOn(mounted);
  pageSays(mounted.page.guest, {
    type: "edit-end",
    requestId,
    cancelled: false,
    plain: true,
    changes: [{ before: "Ship faster", after: "Ship sooner" }],
    element: { selector: "#forged", text: "Forged", tag: "h1", rect: { x: 0, y: 0, w: 1, h: 1 } },
  });
  await waitFor(() => assert.ok(status().includes("Added a text change to your message")), WAIT);
  const [chip] = peekDesignElementChips("chat-1")!.chips as unknown as Array<
    Record<string, unknown>
  >;
  assert.equal(chip!.kind, "text-edit");
  assert.deepEqual(chip!.changes, [{ before: "Ship faster", after: "Ship sooner" }]);
  assert.equal(chip!.selector, "#tagline", "the inspected element's, not the message's");
  assert.equal(chip!.source, "web/src/PriceCard.tsx:12");
  assert.equal(appIframe().hasAttribute("inert"), true, "left");
  await flush();
  assert.equal(document.activeElement?.classList.contains("studio-canvas"), true);
});

test("4b: an edit committed by clicking the composer leaves focus in the composer", async () => {
  const mounted = await inspectEditable({ composer: true });
  const requestId = await editTextOn(mounted);
  const composer = screen.getByRole("textbox", { name: "Composer" });
  composer.focus();
  pageSays(mounted.page.guest, {
    type: "edit-end",
    requestId,
    cancelled: false,
    plain: true,
    changes: [{ before: "Ship faster", after: "Ship now" }],
    element: null,
  });
  await waitFor(() => assert.ok(status().includes("Added a text change to your message")), WAIT);
  await flush();
  assert.equal(document.activeElement === composer, true);
});

test("4b: leaving the frame while editing posts edit-finish without cancelling, and its edit-end still adds the chip", async () => {
  const mounted = await inspectEditable();
  const requestId = await editTextOn(mounted);
  // Anything that leaves the frame (here an escape message; the canvas's Esc and a click outside leave the same way).
  pageSays(mounted.page.guest, { type: "escape" });
  await flush();
  assert.equal(appIframe().hasAttribute("inert"), true, "left");
  await waitFor(
    () =>
      assert.ok(
        mounted.page.sent.some(
          (command) =>
            command.type === "edit-finish" && (command as { cancel?: boolean }).cancel === false,
        ),
      ),
    WAIT,
  );
  pageSays(mounted.page.guest, {
    type: "edit-end",
    requestId,
    cancelled: false,
    plain: true,
    changes: [{ before: "Ship faster", after: "Ship later" }],
    element: null,
  });
  await waitFor(() => assert.equal(peekDesignElementChips("chat-1")?.chips.length, 1), WAIT);
});

test("4b flag off: no Inspect, so no Edit text", async () => {
  setup(canvasWith(appFrame()));
  await mount({ designLive: false });
  assert.equal(screen.queryByRole("button", { name: "Edit text" }), null);
  assert.equal(screen.queryByRole("button", { name: "Inspect" }), null);
});

// ── Phase 4c (S197, S207): keeping a measurement ──

const keepKey = (target: Element | Window, init: Record<string, unknown> = {}) =>
  // On macOS ⌥S types "ß"; the code is what counts. fireEvent returns false when default-prevented.
  !fireEvent.keyDown(target, { key: "ß", code: "KeyS", altKey: true, ...init });
const savedMeasures = (calls: BotTestIpcCall[]) => {
  const saves = calls.filter((call) => call.channel === "designCanvas:save");
  const doc = saves[saves.length - 1]?.args[1] as DesignCanvas | undefined;
  return doc?.frames.find((frame) => frame.id === "app-1")?.measures;
};
async function measuringSibling() {
  const mounted = await openForMeasure();
  mounted.at.target = { x: 40, y: 344, w: 320, h: 120 };
  alt(mounted.summary, "keyDown");
  await moveWithAlt("Pricing");
  await waitFor(() => assert.ok(labels().length > 0), WAIT);
  return mounted;
}
const keepButton = () =>
  within(inspector()!).getByRole("button", { name: "Keep this measurement" });
const keptMeasure = (index: number): DesignMeasure => ({
  id: `m${index}`,
  from: { selector: `#a${index}`, tag: "div", text: "", rect: { x: 0, y: 0, w: 10, h: 10 } },
  to: { selector: `#b${index}`, tag: "div", text: "", rect: { x: 0, y: 20, w: 10, h: 10 } },
  relation: "apart",
  gaps: { kind: "apart", horizontal: null, vertical: 10 },
  state: "ok",
  createdAt: "2026-11-29T00:00:00.000Z",
});

test("4c: with ⌥ measuring a sibling, ⌥S keeps it once, announces Kept the measurement, and ⌥S again says it's already kept", async () => {
  const { summary, calls } = await measuringSibling();
  assert.equal(keepKey(summary), true, "⌥S is default-prevented, so macOS types no ß");
  await waitFor(() => assert.match(status(), /Kept the measurement/u), WAIT);
  const kept = await waitFor(() => {
    const measures = savedMeasures(calls);
    assert.equal(measures?.length, 1);
    return measures![0]!;
  }, WAIT);
  assert.equal(kept.from.selector, "#main > section:nth-of-type(2)");
  assert.equal(kept.to.selector, "#main > section:nth-of-type(3)");
  assert.equal(kept.to.tag, "section");
  assert.equal(kept.relation, "apart");
  // The selected card ends at 320 and the next starts at 344: 24 px apart vertically.
  assert.deepEqual(kept.gaps, { kind: "apart", horizontal: null, vertical: 24 });
  assert.deepEqual(kept.to.rect, { x: 40, y: 344, w: 320, h: 120 });
  assert.equal(keepKey(summary), true);
  await waitFor(() => assert.match(status(), /That measurement is already kept/u), WAIT);
  await flush();
  assert.equal(savedMeasures(calls)?.length, 1);
});

test("4c: two ⌥S presses before the canvas re-renders keep it once, and the second says it's already kept", async () => {
  const { summary, calls } = await measuringSibling();
  // One act: the second press lands before React renders the first keep.
  act(() => {
    keepKey(summary);
    keepKey(summary);
  });
  await waitFor(() => assert.match(status(), /That measurement is already kept/u), WAIT);
  await waitFor(() => assert.equal(savedMeasures(calls)?.length, 1), WAIT);
  await flush();
  assert.equal(savedMeasures(calls)?.length, 1, "one measurement, not two");
});

test("4c: ⌥S with nothing measured announces the hint, and is default-prevented only while the inspector is open", async () => {
  const { summary, calls } = await openForMeasure();
  assert.equal(keepKey(summary), true);
  await waitFor(
    () => assert.match(status(), /Hold ⌥ over another element to measure it first\./u),
    WAIT,
  );
  key(summary, "Escape", { key: "Escape" });
  await waitFor(() => assert.equal(inspector(), null), WAIT);
  assert.equal(keepKey(window), false, "closed: ⌥S is the page's");
  await flush();
  assert.equal(savedMeasures(calls), undefined);
});

test("4c: ⌥S from the composer, with a menu open, or with the canvas inert does nothing and isn't default-prevented", async () => {
  const { at, summary, region, calls } = await openForMeasure({ composer: true });
  at.target = { x: 40, y: 344, w: 320, h: 120 };
  alt(summary, "keyDown");
  await moveWithAlt("Pricing");
  await waitFor(() => assert.ok(labels().length > 0), WAIT);
  const composer = screen.getByRole("textbox", { name: "Composer" });
  assert.equal(keepKey(composer), false, "composer");
  const layer = openLayer("menu");
  try {
    assert.equal(keepKey(summary), false, "menu");
  } finally {
    layer.close();
  }
  region.parentElement!.setAttribute("inert", "");
  try {
    assert.equal(keepKey(window), false, "inert");
  } finally {
    region.parentElement!.removeAttribute("inert");
  }
  await flush();
  assert.equal(savedMeasures(calls), undefined);
  assert.doesNotMatch(status(), /Kept the measurement/u);
});

test("4c: ⌥S with ⌘, Ctrl or ⇧, or repeated, does nothing", async () => {
  const { summary, calls } = await measuringSibling();
  for (const held of [{ metaKey: true }, { ctrlKey: true }, { shiftKey: true }, { repeat: true }]) {
    assert.equal(keepKey(summary, held), false, JSON.stringify(held));
  }
  await flush();
  assert.equal(savedMeasures(calls), undefined);
});

test("4c: Keep on the To parent row keeps the inside measurement to the parent, and advertises no shortcut", async () => {
  const parent = { selector: "#main", tag: "main", text: "Pricing" };
  const { calls } = await mountApp(canvasWith(appFrame()), componentAnswer({ parent }));
  const region = screen.getByRole("region", { name: "Design canvas" });
  region.focus();
  key(region, "KeyX");
  await clickToInspect();
  await waitFor(() => assert.ok(inspector()?.querySelector("dl")), WAIT);
  const keep = keepButton();
  assert.equal(keep.hasAttribute("aria-keyshortcuts"), false);
  fireEvent.click(keep);
  await waitFor(() => assert.match(status(), /Kept the measurement/u), WAIT);
  const kept = await waitFor(() => {
    const measures = savedMeasures(calls);
    assert.equal(measures?.length, 1);
    return measures![0]!;
  }, WAIT);
  assert.equal(kept.relation, "inside");
  assert.equal(kept.to.selector, "#main");
  assert.deepEqual(kept.to.rect, { x: 16, y: 96, w: 368, h: 248 });
  assert.deepEqual(kept.gaps, { kind: "inside", top: 24, right: 24, bottom: 24, left: 24 });
});

test("4c: Keep is aria-disabled, focusable and does nothing when the reply has parentRect but no parent", async () => {
  const { calls } = await openForMeasure();
  const keep = keepButton();
  assert.equal(keep.getAttribute("aria-disabled"), "true");
  keep.focus();
  assert.equal(document.activeElement, keep);
  fireEvent.click(keep);
  await flush();
  assert.equal(savedMeasures(calls), undefined);
});

test("4c: the 21st keep on a frame says the frame is full", async () => {
  const full = appFrame({
    measures: Array.from({ length: 20 }, (_, index) => keptMeasure(index)),
  } as Partial<DesignFrame>);
  const { summary, at, calls } = await openForMeasure({ doc: canvasWith(full) });
  at.target = { x: 40, y: 344, w: 320, h: 120 };
  alt(summary, "keyDown");
  await moveWithAlt("Pricing");
  await waitFor(() => assert.ok(labels().length > 0), WAIT);
  assert.equal(keepKey(summary), true);
  await waitFor(
    () => assert.match(status(), /This frame has 20 measurements\. Remove one first\./u),
    WAIT,
  );
  await flush();
  assert.equal(savedMeasures(calls), undefined);
});

test("4c: a keep is one undo step", async () => {
  const { summary, region, calls } = await measuringSibling();
  keepKey(summary);
  await waitFor(() => assert.equal(savedMeasures(calls)?.length, 1), WAIT);
  alt(summary, "keyUp");
  key(summary, "Escape", { key: "Escape" });
  await waitFor(() => assert.equal(inspector(), null), WAIT);
  region.focus();
  fireEvent.keyDown(region, {
    key: "z",
    code: "KeyZ",
    ...(isMacPlatform() ? { metaKey: true } : { ctrlKey: true }),
  });
  await waitFor(() => assert.equal(savedMeasures(calls), undefined), WAIT);
});

// ── 5a: token names and Off scale (S214, S221, S256) ──

const DESIGN_MD = {
  status: "ok",
  appRoot: ".",
  path: "DESIGN.md",
  hash: "h1",
  tokens: [
    { path: "colors.primary", kind: "color", value: "#1B1C1E" },
    { path: "spacing.md", kind: "dimension", value: "16px" },
  ],
};
const allPadding = (value: string) => ({
  paddingTop: value,
  paddingRight: value,
  paddingBottom: value,
  paddingLeft: value,
});
/** The page answers inspects with `values` (and own text), tokens-read with `vars`, and scan with nothing. */
function tokenAnswer(
  values: Record<string, unknown>,
  vars: Array<{ name: string; value: string }> = [],
): Answer {
  return (command) => {
    if (command.type === "tokens-read")
      return {
        type: "tokens",
        requestId: command.requestId,
        rootFontSize: 16,
        vars,
        truncated: false,
      };
    if (command.type === "scan")
      return {
        type: "scanned",
        requestId: command.requestId,
        groups: [],
        elements: 0,
        truncated: false,
      };
    return componentAnswer({ values: rawInspectValues(values), ownText: true })(command);
  };
}
async function inspectWith(
  values: Record<string, unknown>,
  options: { designSystem?: () => unknown; vars?: Array<{ name: string; value: string }> } = {},
) {
  const mounted = await mountApp(canvasWith(appFrame()), tokenAnswer(values, options.vars), {
    "designCanvas:designSystem": options.designSystem ?? (() => DESIGN_MD),
  });
  mounted.region.focus();
  key(mounted.region, "KeyX");
  await clickToInspect();
  const dialog = await waitFor(() => {
    const found = inspector();
    assert.ok(found);
    return found;
  }, WAIT);
  return { ...mounted, dialog };
}
/** The value cell beside `name`, and its text. */
const rowCell = (dialog: HTMLElement, name: string) => {
  const term = within(dialog)
    .getAllByText(name)
    .find((element) => element.tagName === "DT");
  assert.ok(term?.nextElementSibling, `a ${name} row`);
  return term.nextElementSibling as HTMLElement;
};
const rowText = (dialog: HTMLElement, name: string) => rowCell(dialog, name).textContent ?? "";

test("5a: a padding of 16px on a DESIGN.md spacing.md shows spacing.md", async () => {
  const { dialog, calls } = await inspectWith(allPadding("16px"));
  await waitFor(() => assert.match(rowText(dialog, "Padding"), /16px\s*· spacing\.md/u), WAIT);
  assert.deepEqual(calls.find((call) => call.channel === "designCanvas:designSystem")?.args, [
    { chatId: "chat-1", appRoot: "." },
  ]);
});

test("5a: a padding of 13px is labelled Off scale, and its description names the nearest token and the source", async () => {
  const { dialog } = await inspectWith(allPadding("13px"));
  const label = await waitFor(
    () => within(rowCell(dialog, "Padding")).getByText("Off scale"),
    WAIT,
  );
  const described = document.getElementById(label.getAttribute("aria-describedby") ?? "");
  assert.equal(
    described?.textContent,
    "Not on the spacing scale from DESIGN.md. Nearest: spacing.md (16px).",
  );
  // The label carries its meaning in text, not colour alone.
  assert.equal(label.textContent, "Off scale");
});

test("5a: a colour within ΔE00 2 of colors.primary names it; one far from it is off scale", async () => {
  const near = await inspectWith({ color: "rgb(26, 28, 30)" });
  await waitFor(
    () => assert.match(rowText(near.dialog, "Colour"), /#1a1c1e\s*· colors\.primary/u),
    WAIT,
  );
  cleanup();
  const far = await inspectWith({ color: "rgb(200, 30, 30)" });
  await waitFor(() => assert.ok(rowText(far.dialog, "Colour").includes("Off scale")), WAIT);
  const label = within(rowCell(far.dialog, "Colour")).getByText("Off scale");
  assert.match(
    document.getElementById(label.getAttribute("aria-describedby") ?? "")?.textContent ?? "",
    /colour scale from DESIGN\.md\. Nearest: colors\.primary/u,
  );
});

test("5a: rows render without names while the set is loading, then gain them", async () => {
  let answer: (value: unknown) => void = () => undefined;
  const held = new Promise((resolve) => (answer = resolve));
  const { dialog } = await inspectWith(allPadding("16px"), { designSystem: () => held });
  await waitFor(() => assert.match(rowText(dialog, "Padding"), /^16px$/u), WAIT);
  await flush();
  assert.equal(rowText(dialog, "Padding"), "16px", "no name before the set arrives");
  await act(async () => answer(DESIGN_MD));
  await waitFor(() => assert.match(rowText(dialog, "Padding"), /spacing\.md/u), WAIT);
});

test("5a: a set that arrives after the selection moved to another frame isn't applied to it", async () => {
  const other = appFrame({ id: "app-2", title: "Checkout", x: 700, route: "/checkout" });
  // Each DESIGN.md read answers on its own, with its own token name.
  const pending: Array<(value: unknown) => void> = [];
  const named = (name: string) => ({
    ...DESIGN_MD,
    tokens: [{ path: name, kind: "dimension", value: "16px" }],
  });
  const calls = setup(canvasWith(appFrame(), other), {
    "designCanvas:designSystem": () => new Promise((resolve) => pending.push(resolve)),
  });
  const region = await mount();
  const iframes = await waitFor(() => {
    const found = [...document.querySelectorAll<HTMLIFrameElement>("iframe[data-app-frame-id]")];
    assert.equal(found.length, 2);
    return found;
  }, WAIT);
  for (const iframe of iframes)
    standIn(iframe, "aiden-app:", () => tokenAnswer(allPadding("16px")));
  region.focus();
  key(region, "KeyX");
  await clickToInspect("Pricing");
  await waitFor(() => assert.ok(inspector()), WAIT);
  await clickToInspect("Checkout");
  await waitFor(
    () =>
      assert.equal(calls.filter((call) => call.channel === "designCanvas:designSystem").length, 2),
    WAIT,
  );
  // Pricing's read lands after the move: Checkout shows none of it.
  await act(async () => pending[0]!(named("spacing.pricing")));
  await flush();
  const dialog = inspector()!;
  await waitFor(() => assert.match(rowText(dialog, "Padding"), /16px/u), WAIT);
  assert.doesNotMatch(
    rowText(dialog, "Padding"),
    /spacing\.pricing/u,
    "Pricing's set isn't Checkout's",
  );
  assert.equal(
    within(dialog).queryAllByText(/Tokens:/u).length,
    0,
    "no sources line before Checkout's own set",
  );
  // Checkout's own read names its token.
  await act(async () => pending[1]!(named("spacing.checkout")));
  await flush();
  await waitFor(() => assert.match(rowText(inspector()!, "Padding"), /spacing\.checkout/u), WAIT);
  assert.equal(
    within(inspector()!).queryAllByText(/Tokens:/u).length,
    1,
    "one sources line, for the frame shown",
  );
});

test("5a: a file frame shows no token names", async () => {
  const file: DesignFrame = {
    id: "page-1f",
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
  const calls = setup(canvasWith(file), { "designCanvas:designSystem": () => DESIGN_MD });
  const region = await mount();
  const iframe = await waitFor(() => {
    const element = document.querySelector<HTMLIFrameElement>('iframe[data-frame-id="page-1f"]');
    assert.ok(element);
    return element;
  }, WAIT);
  standIn(
    iframe,
    "aiden-design:",
    () => (command) =>
      command.type === "inspect-at"
        ? {
            type: "inspected",
            requestId: command.requestId,
            element: rawInspected({ values: rawInspectValues(allPadding("13px")), ownText: true }),
          }
        : undefined,
  );
  region.focus();
  key(region, "KeyX");
  await clickToInspect("Hero");
  await waitFor(() => assert.match(rowText(inspector()!, "Padding"), /13px/u), WAIT);
  await flush();
  assert.equal(within(inspector()!).queryByText("Off scale"), null);
  assert.equal(within(inspector()!).queryByText(/Tokens:/u), null);
  assert.equal(
    calls.some((call) => call.channel === "designCanvas:designSystem"),
    false,
    "nothing asked for a file frame",
  );
});

test("5a: the sources line names DESIGN.md and CSS variables, and a DESIGN.md that can't be read says why", async () => {
  const vars = [{ name: "--radius-md", value: "8px" }];
  const first = await inspectWith(allPadding("16px"), { vars });
  await waitFor(
    () =>
      assert.ok(
        within(first.dialog).getByText(
          "Tokens: DESIGN.md (colours, spacing), CSS variables (radii)",
        ),
      ),
    WAIT,
  );
  cleanup();
  const missing = await inspectWith(allPadding("16px"), {
    vars,
    designSystem: () => ({ status: "missing", appRoot: "." }),
  });
  await waitFor(
    () =>
      assert.ok(
        within(missing.dialog).getByText(
          "Tokens: CSS variables (radii). This app has no DESIGN.md.",
        ),
      ),
    WAIT,
  );
});
