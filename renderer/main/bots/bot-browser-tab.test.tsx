import { botPanel, emitBotTestNotification, installBotTestIpc } from "./test-dom";
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { afterEach, beforeEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { TooltipProvider } from "../../components/ui";

registerHooks({
  resolve(specifier, context, next) {
    if (specifier.endsWith(".css"))
      return { url: "data:text/javascript,export%20default%20%7B%7D", shortCircuit: true };
    return next(specifier, context);
  },
});

const { BrowserPanel } = await import("../../components/browser-panel");
import {
  BUILT_IN_BROWSER_PROFILES,
  DEFAULT_BROWSER_SETTINGS,
  type BrowserMenuChoice,
  type BrowserMenuItem,
  type BrowserState,
  type BrowserTab,
} from "../../shared/browser";
import type { BotLiveSnapshot } from "../../shared/bot-live";
import { BOT_PANEL_OPEN_KEY, BOT_PANEL_TAB_KEY } from "./bot-panel-context";
import { botFixture } from "./test-fixtures";
import { mountWithBotRouter } from "./test-providers";

const WORKSPACE = "bot-home-1";

beforeEach(() => localStorage.clear());
afterEach(cleanup);

function browserTab(overrides: Partial<BrowserTab> = {}): BrowserTab {
  return {
    id: "tab-1",
    workspaceId: WORKSPACE,
    profileId: "bot:bot-1",
    url: "https://github.com/login",
    title: "Sign in to GitHub",
    loading: false,
    canGoBack: false,
    canGoForward: false,
    crashed: false,
    audible: false,
    muted: false,
    viewport: { mode: "fill", width: 1280, height: 720 },
    appearance: "system",
    zoom: 1,
    recording: false,
    agentControlling: false,
    floating: false,
    visible: true,
    ...overrides,
  };
}

function browserState(tabs: BrowserTab[]): BrowserState {
  return {
    workspaceId: WORKSPACE,
    revision: 1,
    tabs,
    activeTabId: tabs[0]?.id ?? null,
    profiles: structuredClone(BUILT_IN_BROWSER_PROFILES),
    defaults: structuredClone(DEFAULT_BROWSER_SETTINGS),
    agentAccessOverride: "inherit",
    agentAccessAllowed: true,
    history: [{ url: "https://bank.example/", title: "My bank", visitedAt: 1 }],
    servers: [],
  };
}

function chatSnapshot(): BotLiveSnapshot {
  return {
    botId: "bot-1",
    epoch: "e1",
    seq: 0,
    entries: [],
    partial: null,
    state: { kind: "idle" },
    question: null,
    activity: null,
    queued: [],
  };
}

/** The browser IPC as the Bot's own browser answers it: `state()` is read on every call. */
function browserIpc(state: () => BrowserState) {
  return {
    "bots:browser:workspace": () => ({ workspaceId: WORKSPACE }),
    "browser:get-state": (workspaceId: unknown) => {
      assert.equal(workspaceId, WORKSPACE);
      return state();
    },
    "browser:command": () => ({ state: state() }),
  };
}

async function mountBotChat(
  state: () => BrowserState,
  handlers: Record<string, (...args: unknown[]) => unknown> = {},
) {
  const calls = installBotTestIpc({
    "bots:get": () => botFixture(),
    "bots:pendingApprovals": () => [],
    "bots:live:subscribe": () => chatSnapshot(),
    "bots:live:unsubscribe": () => undefined,
    "bots:routines:list": () => [],
    ...browserIpc(state),
    ...handlers,
  });
  const mounted = await mountWithBotRouter(null, { initialPath: "/bots/bot-1/chat" });
  await screen.findByRole("button", { name: "Planner settings" });
  return { calls, ...mounted };
}

const renderPanel = (ui: React.ReactElement) => render(<TooltipProvider>{ui}</TooltipProvider>);

const panelTabs = () =>
  within(botPanel())
    .queryAllByRole("tab")
    .filter((tab) => tab.closest(".browser-panel") === null);
const tabNames = () => panelTabs().map((tab) => tab.textContent);
const selectedView = () => {
  const subViewHeading = botPanel().querySelector<HTMLElement>(
    '[data-bot-panel-header="subview"] h2',
  );
  if (subViewHeading) return subViewHeading.textContent;
  return panelTabs().find((tab) => tab.getAttribute("aria-selected") === "true")?.textContent;
};

test("Browser joins the Bot panel once its browser has a tab; a saved Browser tab shows Activity until then", async () => {
  localStorage.setItem(BOT_PANEL_OPEN_KEY, "true");
  localStorage.setItem(BOT_PANEL_TAB_KEY, "browser");
  let tabs: BrowserTab[] = [];
  await mountBotChat(() => browserState(tabs));
  await waitFor(() => assert.equal(selectedView(), "Activity"));
  assert.deepEqual(tabNames(), ["Activity", "Library", "Settings"]);
  assert.equal(botPanel().querySelector("[data-bot-browser-card]"), null);

  tabs = [browserTab()];
  await act(async () =>
    emitBotTestNotification("browser:event", { type: "state", state: browserState(tabs) }),
  );
  await waitFor(() =>
    assert.equal(
      selectedView(),
      "Browser",
      "the saved choice comes back once there is something to show",
    ),
  );

  // Closing the last tab keeps the Browser view where the person is.
  tabs = [];
  await act(async () =>
    emitBotTestNotification("browser:event", { type: "state", state: browserState(tabs) }),
  );
  assert.equal(selectedView(), "Browser");
  assert.ok(await within(botPanel()).findByText(/Planner opens pages here/u));
});

test("a tab the Bot opens to show reveals its Browser tab without taking focus from the person", async () => {
  let tabs: BrowserTab[] = [];
  await mountBotChat(() => browserState(tabs));
  assert.equal(botPanel().getAttribute("data-state"), "closed");
  const composer = screen.getByRole("textbox");
  composer.focus();

  tabs = [browserTab({ agentControlling: true, url: "https://shop.example.com/", title: "Shop" })];
  await act(async () =>
    emitBotTestNotification("browser:event", {
      type: "show",
      workspaceId: WORKSPACE,
      tabId: "tab-1",
    }),
  );
  await waitFor(() => assert.equal(botPanel().getAttribute("data-state"), "open"));
  assert.equal(selectedView(), "Browser");
  assert.ok(await within(botPanel()).findByText("Planner is using this browser"));
  await act(() => new Promise<void>((resolve) => requestAnimationFrame(() => resolve())));
  assert.equal(
    document.activeElement === composer,
    true,
    "the person keeps typing where they were",
  );

  // Another Bot's browser opening a tab changes nothing here.
  await act(async () =>
    emitBotTestNotification("browser:event", {
      type: "show",
      workspaceId: "bot-home-2",
      tabId: "x",
    }),
  );
  assert.equal(selectedView(), "Browser");
});

test("a Bot's browser has no profile choice, annotations, DevTools, capture, recording or floating; a workspace browser keeps them", async () => {
  const state = browserState([browserTab()]);
  let items: BrowserMenuItem[] = [];
  installBotTestIpc({
    ...browserIpc(() => state),
    "browser:popup-menu": (_id, _point, choices) => {
      items = choices as BrowserMenuItem[];
      return null;
    },
  });
  const menuItems = async () => {
    items = [];
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Browser menu" })));
    return items.flatMap((item) => (item?.enabled ? [item.label] : []));
  };

  const workspace = renderPanel(<BrowserPanel workspaceId={WORKSPACE} active />);
  await screen.findByRole("tab", { name: "Sign in to GitHub" });
  assert.ok(screen.getByRole("button", { name: "Choose browser profile" }));
  assert.ok(screen.getByRole("button", { name: "Grab element" }));
  assert.ok(screen.getByRole("button", { name: "Annotate" }));
  const full = await menuItems();
  for (const item of [
    "Open DevTools",
    "Record browser",
    "Float browser over chat",
    "Open separate preview window",
    "Clear cookies",
  ]) {
    assert.ok(
      full.some((entry) => entry.includes(item)),
      item,
    );
  }
  workspace.unmount();

  renderPanel(<BrowserPanel workspaceId={WORKSPACE} active variant="bot" agentName="Planner" />);
  await screen.findByRole("tab", { name: "Sign in to GitHub" });
  assert.equal(screen.queryByRole("button", { name: "Choose browser profile" }), null);
  assert.equal(screen.queryByRole("button", { name: "Grab element" }), null);
  assert.equal(screen.queryByRole("button", { name: "Annotate" }), null);
  const bot = await menuItems();
  assert.ok(bot.some((entry) => entry.includes("Open in system browser")));
  for (const item of [
    "Open DevTools",
    "Capture screenshot",
    "Record browser",
    "Float browser over chat",
    "Open separate preview window",
    "Clear cookies",
    "Browser settings",
  ]) {
    assert.equal(
      bot.some((entry) => entry.includes(item)),
      false,
      item,
    );
  }
});

test("switching tabs dismisses the open menu and discards a delayed selection", async () => {
  let state = browserState([browserTab(), browserTab({ id: "tab-2", title: "Other page" })]);
  let chooseReload!: () => void;
  const calls = installBotTestIpc({
    ...browserIpc(() => state),
    "browser:dismiss-menu": () => undefined,
    "browser:popup-menu": (_id, _point, choices) =>
      new Promise<BrowserMenuChoice>((resolve) => {
        const index = (choices as BrowserMenuItem[]).findIndex(
          (item) => item?.label === "Hard reload",
        );
        assert.ok(index >= 0);
        chooseReload = () => resolve({ index, shiftKey: false });
      }),
  });
  renderPanel(<BrowserPanel workspaceId={WORKSPACE} active />);
  await screen.findByRole("tab", { name: "Sign in to GitHub" });
  const trigger = screen.getByRole("button", { name: "Browser menu" });
  fireEvent.click(trigger);
  assert.equal(trigger.getAttribute("aria-expanded"), "true");

  state = { ...state, activeTabId: "tab-2", revision: state.revision + 1 };
  await act(async () => emitBotTestNotification("browser:event", { type: "state", state }));
  assert.equal(trigger.getAttribute("aria-expanded"), "false");
  assert.ok(calls.some((call) => call.channel === "browser:dismiss-menu"));
  await act(async () => chooseReload());
  assert.equal(
    calls.some(
      (call) =>
        call.channel === "browser:command" &&
        (call.args[1] as { action: string }).action === "reload",
    ),
    false,
  );
});

test("a tab the person holds says so and names the Bot, and an empty Bot browser never lists the person's history", async () => {
  let state = browserState([browserTab({ heldForPerson: { reason: "sign_in" } })]);
  installBotTestIpc(browserIpc(() => state));
  const view = renderPanel(
    <BrowserPanel workspaceId={WORKSPACE} active variant="bot" agentName="Planner" />,
  );
  const notice = await screen.findByText(
    /This tab is yours: sign in, then choose I’m done on Planner’s card/u,
  );
  assert.equal(notice.getAttribute("role"), "status");
  view.unmount();

  state = browserState([]);
  const workspace = renderPanel(<BrowserPanel workspaceId={WORKSPACE} active />);
  assert.ok(await screen.findByText("My bank"), "a workspace browser starts from recent pages");
  workspace.unmount();
  renderPanel(<BrowserPanel workspaceId={WORKSPACE} active variant="bot" agentName="Planner" />);
  assert.ok(await screen.findByText(/Planner opens pages here, with its own sign-ins/u));
  assert.equal(screen.queryByText("My bank"), null);
});

test("a sign-in opened from a phone shows its held tab once the chat opens, and only that once", async () => {
  // The phone's Open brought this chat forward after the tab was already held,
  // so there was no "show" left to hear.
  let tabs: BrowserTab[] = [browserTab({ heldForPerson: { reason: "sign_in" } })];
  await mountBotChat(() => browserState(tabs));
  await waitFor(() => assert.equal(botPanel().getAttribute("data-state"), "open"));
  assert.equal(selectedView(), "Browser");

  // The person returns to Activity; coming back to the window, or the tab
  // loading, doesn't pull them back to the same hold.
  fireEvent.click(within(botPanel()).getByRole("button", { name: "Back to Planner" }));
  assert.equal(selectedView(), "Activity");
  await act(async () => window.dispatchEvent(new Event("focus")));
  await act(async () =>
    emitBotTestNotification("browser:event", { type: "state", state: browserState(tabs) }),
  );
  assert.equal(selectedView(), "Activity");

  // A later sign-in in another tab is new: it shows.
  tabs = [
    ...tabs,
    browserTab({ id: "tab-2", title: "Sign in to Slack", heldForPerson: { reason: "sign_in" } }),
  ];
  await act(async () =>
    emitBotTestNotification("browser:event", { type: "state", state: browserState(tabs) }),
  );
  await waitFor(() => assert.equal(selectedView(), "Browser"));
});

test("Open sign-in on the Mac moves the person into the Bot's Browser tab, where the held sign-in page is", async () => {
  let tabs: BrowserTab[] = [];
  const signIn = {
    botId: "bot-1",
    waitId: "wait-s",
    toolCallId: "tool-s",
    kind: "sign_in" as const,
    action: "Sign in to github.com",
    open: { url: "https://github.com" },
    origin: "https://github.com",
    target: "browser" as const,
    source: "tool" as const,
  };
  await mountBotChat(() => browserState(tabs), {
    "bots:live:subscribe": () => ({
      ...chatSnapshot(),
      state: { kind: "running", submissionId: "sub-1" },
      handoff: signIn,
    }),
    // As main opens it: a new tab, shown and held for the person, then the answer.
    "bots:openHandoff": () => {
      tabs = [browserTab({ heldForPerson: { reason: "sign_in" } })];
      emitBotTestNotification("browser:event", {
        type: "show",
        workspaceId: WORKSPACE,
        tabId: "tab-1",
      });
      emitBotTestNotification("browser:event", { type: "state", state: browserState(tabs) });
      return { opened: "browser" };
    },
  });
  assert.equal(botPanel().getAttribute("data-state"), "closed");
  const card = await screen.findByRole("group", { name: "Planner needs you" });
  const open = within(card).getByRole("button", { name: "Take control to sign in" });
  open.focus();
  await act(async () => fireEvent.click(open));

  await waitFor(() => assert.equal(selectedView(), "Browser"));
  assert.ok(
    await within(botPanel()).findByText(
      /This tab is yours: sign in, then choose I’m done on Planner’s card/u,
    ),
  );
  // The person asked for it, so focus follows them there; a tab the Bot opens leaves focus alone.
  await waitFor(() =>
    assert.equal(
      document.activeElement ===
        within(botPanel()).getByRole("button", { name: "Back to Planner" }),
      true,
    ),
  );
  assert.ok(botPanel().contains(document.activeElement));
});
