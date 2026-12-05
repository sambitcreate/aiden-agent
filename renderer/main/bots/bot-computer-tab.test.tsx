import { emitBotTestNotification, installBotTestIpc, type BotTestIpcCall } from "./test-dom";
import assert from "node:assert/strict";
import { afterEach, beforeEach, test } from "node:test";
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { DISABLED_APP_CAPABILITIES, type AppCapabilities } from "../../lib/app-capabilities";
import {
  BOT_COMPUTERS_CHANGED_CHANNEL,
  DEFAULT_BOT_COMPUTERS_SETTINGS,
  type BotComputersStatus,
  type BotComputerStatus,
} from "../../shared/bot-computers";
import type { BotLiveSnapshot } from "../../shared/bot-live";
import { BOT_PANEL_OPEN_KEY, BOT_PANEL_TAB_KEY } from "./bot-panel-context";
import { botFixture } from "./test-fixtures";
import { mountWithBotRouter } from "./test-providers";

const VM = "aiden-bot-0123456789abcdef";
const MAC: AppCapabilities = {
  ...DISABLED_APP_CAPABILITIES,
  platform: "darwin",
  bots: true,
  botComputers: true,
};

beforeEach(() => localStorage.clear());
afterEach(cleanup);

function computer(overrides: Partial<BotComputerStatus> = {}): BotComputerStatus {
  return {
    botId: "bot-1",
    vmName: VM,
    computerId: VM,
    computerName: "Ada's computer",
    shared: false,
    state: "stopped",
    baseBuild: "25G83",
    outdated: false,
    controller: "bot",
    ...overrides,
  };
}

function status(computers: BotComputerStatus[]): BotComputersStatus {
  return {
    setup: { kind: "ready", baseBuild: "25G83", baseVersion: "26.6.2", updateAvailable: false },
    settings: { ...DEFAULT_BOT_COMPUTERS_SETTINGS },
    diskUsedBytes: 0,
    vms: [],
    computers,
    requirements: {
      downloadBytes: 3_221_225_472,
      baseDiskBytes: 8_000_000_000,
      setupFreeBytes: 24_696_061_952,
      memoryPerComputerBytes: 4 * 1024 ** 3,
      baseVersion: "13",
      maxRunningLimit: 4,
    },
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

const never = () => new Promise<never>(() => undefined);

async function mountBotChat(
  state: { computers: BotComputerStatus[] },
  handlers: Record<string, (...args: unknown[]) => unknown> = {},
  capabilities: AppCapabilities = MAC,
) {
  const calls = installBotTestIpc({
    "bots:get": () => botFixture(),
    "bots:pendingApprovals": () => [],
    "bots:live:subscribe": () => chatSnapshot(),
    "bots:live:unsubscribe": () => undefined,
    "bots:routines:list": () => [],
    "botComputers:status": () => status(state.computers),
    "botComputers:pointer": () => null,
    // The screen's own grant (start: false) is held, so no stream connects in the DOM.
    "botComputers:viewerGrant": never,
    ...handlers,
  });
  const mounted = await mountWithBotRouter(null, { initialPath: "/bots/bot-1/chat", capabilities });
  await screen.findByRole("button", { name: "Planner settings" });
  return { calls, ...mounted };
}

const botPanel = (): HTMLElement => {
  const panel = document.getElementById("bot-panel");
  assert.ok(panel, "the Bot panel is mounted");
  return panel;
};
const panelTabs = () => within(botPanel()).queryAllByRole("tab");
const selectedView = () => {
  const subViewHeading = botPanel().querySelector<HTMLElement>(
    '[data-bot-panel-header="subview"] h2',
  );
  if (subViewHeading) return subViewHeading.textContent;
  return panelTabs().find((tab) => tab.getAttribute("aria-selected") === "true")?.textContent;
};
const computerCard = () => botPanel().querySelector<HTMLButtonElement>("[data-bot-computer-card]");
const computerCalls = (calls: BotTestIpcCall[], channel?: string) =>
  calls.filter((call) =>
    channel ? call.channel === channel : call.channel.startsWith("botComputers:"),
  );

function openPanelOn(tab: string) {
  localStorage.setItem(BOT_PANEL_OPEN_KEY, "true");
  localStorage.setItem(BOT_PANEL_TAB_KEY, tab);
}

test("Computer is never offered where this Mac has no Bot computers, and main is never asked", async () => {
  openPanelOn("computer");
  const linux: AppCapabilities = { ...DISABLED_APP_CAPABILITIES, platform: "linux", bots: true };
  const { calls } = await mountBotChat({ computers: [computer({ state: "running" })] }, {}, linux);
  await waitFor(() => assert.equal(selectedView(), "Activity"));
  assert.equal(computerCard(), null);
  assert.deepEqual(computerCalls(calls), []);
});

test("Computer card joins Activity while the Bot has a computer, and a saved Computer view falls back once it is gone", async () => {
  openPanelOn("computer");
  const state = { computers: [] as BotComputerStatus[] };
  await mountBotChat(state);
  await waitFor(() => assert.equal(selectedView(), "Activity"));
  assert.equal(computerCard(), null, "a Bot without a computer");

  act(() => emitBotTestNotification(BOT_COMPUTERS_CHANGED_CHANNEL, status([computer()])));
  await waitFor(() => assert.equal(selectedView(), "Computer"));

  // Returning to Activity shows the sleeping Computer overview card with its thumbnail.
  fireEvent.click(within(botPanel()).getByRole("button", { name: "Back to Planner" }));
  await waitFor(() => assert.ok(computerCard()));
  assert.match(computerCard()!.textContent ?? "", /Asleep/u);
  assert.ok(botPanel().querySelector('[data-bot-computer-thumbnail="asleep"]'));

  act(() => emitBotTestNotification(BOT_COMPUTERS_CHANGED_CHANNEL, status([])));
  await waitFor(() => assert.equal(computerCard() === null, true, "the computer was removed"));
});

test("on the shared computer the Activity card names that computer and says when the Bot is waiting its turn", async () => {
  openPanelOn("activity");
  const shared = computer({
    computerId: "shared",
    computerName: "Shared computer",
    shared: true,
    state: "running",
  });
  await mountBotChat({ computers: [shared] });
  await waitFor(() => assert.ok(computerCard()));
  assert.equal(
    computerCard()!.getAttribute("aria-label"),
    "Shared computer",
    "other Bots use it too, so it is not named for this Bot",
  );

  act(() =>
    emitBotTestNotification(
      BOT_COMPUTERS_CHANGED_CHANNEL,
      status([
        { ...shared, activeBotId: "bot-2", queuePosition: 1, activity: "Ben is using Chromium" },
      ]),
    ),
  );
  await waitFor(() => assert.match(computerCard()!.textContent ?? "", /Waiting its turn \(#1\)/u));
  assert.doesNotMatch(
    computerCard()!.textContent ?? "",
    /Ben is using Chromium/u,
    "another Bot's activity is not this Bot's",
  );
});

test("a Computer view restored at launch never starts the computer; the person opening it from Activity does", async () => {
  openPanelOn("computer");
  const state = { computers: [computer()] };
  let finishStart: (() => void) | undefined;
  const { calls } = await mountBotChat(state, {
    "botComputers:viewerGrant": (_botId, options) =>
      (options as { start: boolean }).start
        ? new Promise((resolve) => {
            finishStart = () => {
              state.computers = [computer({ state: "running" })];
              resolve({
                hostId: "bot-computers",
                deviceId: VM,
                grant: {
                  origin: "http://127.0.0.1:52100",
                  token: "a".repeat(43),
                  expiresAt: Date.now() + 60_000,
                },
              });
            };
          })
        : never(),
  });
  await waitFor(() => assert.equal(selectedView(), "Computer"));
  const panel = botPanel();
  await within(panel).findByText("Planner's computer is off");
  assert.ok(within(panel).getByRole("button", { name: "Start" }));
  assert.deepEqual(
    computerCalls(calls, "botComputers:viewerGrant"),
    [],
    "nothing started on its own",
  );

  fireEvent.click(within(panel).getByRole("button", { name: "Back to Planner" }));
  await waitFor(() => assert.ok(computerCard()));
  fireEvent.click(computerCard()!);
  await waitFor(() =>
    assert.deepEqual(
      computerCalls(calls, "botComputers:viewerGrant").map((call) => call.args),
      [["bot-1", { start: true }]],
    ),
  );
  const banner = within(panel)
    .getByText("Starting Planner's computer…")
    .closest("[data-bot-computer-banner]");
  assert.equal(banner?.getAttribute("role"), "status", "the start is announced");

  await act(async () => finishStart?.());
  // The start refreshes the status; the running computer's screen replaces the banner.
  const screenElement = await waitFor(() => {
    const element = panel.querySelector<HTMLElement>(`[data-bot-computer-screen="${VM}"]`);
    assert.ok(element, "the live screen");
    return element;
  });
  assert.equal(screenElement.getAttribute("role"), "application");
  assert.equal(within(panel).queryByText("Starting Planner's computer…"), null);
  // The screen asks only for a grant that never starts anything.
  await waitFor(() =>
    assert.deepEqual(
      computerCalls(calls, "botComputers:viewerGrant").map(
        (call) => (call.args[1] as { start: boolean }).start,
      ),
      [true, false],
    ),
  );
});

test("while the Bot drives, the screen is read-only with its avatar at the last action point, and Take over and Give back hand it across", async () => {
  openPanelOn("computer");
  const running = computer({ state: "running", activity: "Clicking Save" });
  const { calls } = await mountBotChat(
    { computers: [running] },
    {
      "botComputers:pointer": () => ({ x: 256, y: 576, width: 1024, height: 768 }),
      "botComputers:takeOver": () => ({ ...running, controller: "person", activity: undefined }),
      "botComputers:giveBack": () => ({ ...running, controller: "bot" }),
    },
  );
  const panel = botPanel();
  const screenElement = await waitFor(() => {
    const element = panel.querySelector<HTMLElement>("[data-bot-computer-screen]");
    assert.ok(element);
    return element;
  });
  assert.match(
    screenElement.getAttribute("aria-label") ?? "",
    /Planner is using it; click or type here to take over/u,
  );
  assert.ok(within(panel).getByText("Planner is using it · Click or type to take over"));
  assert.ok(within(panel).getByText("Clicking Save"), "the status line says what the Bot is doing");
  const avatar = await waitFor(() => {
    const element = panel.querySelector<HTMLElement>("[data-bot-computer-pointer]");
    assert.ok(element, "the Bot's avatar on the screen");
    return element;
  });
  assert.equal(avatar.style.left, "25%");
  assert.equal(avatar.style.top, "75%");

  fireEvent.click(within(panel).getByRole("button", { name: "Take over" }));
  await waitFor(() => assert.ok(within(panel).getByRole("button", { name: "Give back" })));
  assert.deepEqual(
    computerCalls(calls, "botComputers:takeOver").map((call) => call.args),
    [["bot-1"]],
  );
  assert.ok(within(panel).getByText("You're using Planner's computer"));
  assert.equal(within(panel).queryByText("Planner is using it · Click or type to take over"), null);
  assert.equal(
    panel.querySelector("[data-bot-computer-pointer]"),
    null,
    "no avatar while the person drives",
  );
  const polled = computerCalls(calls, "botComputers:pointer").length;

  fireEvent.click(within(panel).getByRole("button", { name: "Give back" }));
  await waitFor(() => assert.ok(within(panel).getByRole("button", { name: "Take over" })));
  assert.deepEqual(
    computerCalls(calls, "botComputers:giveBack").map((call) => call.args),
    [["bot-1"]],
  );
  assert.ok(
    computerCalls(calls, "botComputers:pointer").length > polled,
    "the avatar is read again once the Bot drives",
  );

  // Input on the screen takes over in main; its broadcast flips the tab the same way.
  act(() =>
    emitBotTestNotification(
      BOT_COMPUTERS_CHANGED_CHANNEL,
      status([{ ...running, controller: "person" }]),
    ),
  );
  await waitFor(() => assert.ok(within(panel).getByRole("button", { name: "Give back" })));
});

test("with Browser and Computer both shown, Activity offers both cards and clicking Computer starts it", async () => {
  openPanelOn("activity");
  const workspaceId = "bot-home-1";
  const browserState = {
    workspaceId,
    revision: 1,
    activeTabId: "tab-1",
    profiles: [],
    defaults: {},
    agentAccessOverride: "inherit",
    agentAccessAllowed: true,
    history: [],
    servers: [],
    tabs: [
      {
        id: "tab-1",
        workspaceId,
        profileId: "bot:bot-1",
        url: "https://example.com/",
        title: "Example",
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
      },
    ],
  };
  const { calls } = await mountBotChat(
    { computers: [computer()] },
    {
      "bots:browser:workspace": () => ({ workspaceId }),
      "browser:get-state": () => browserState,
      "botComputers:viewerGrant": never,
    },
  );
  const panel = botPanel();
  await waitFor(() => assert.ok(computerCard()));
  await waitFor(() => assert.ok(panel.querySelector("[data-bot-browser-card]")));
  fireEvent.click(computerCard()!);
  await waitFor(() => assert.equal(selectedView(), "Computer"));
  await waitFor(() =>
    assert.deepEqual(
      computerCalls(calls, "botComputers:viewerGrant").map((call) => call.args),
      [["bot-1", { start: true }]],
      "choosing Computer from Activity is the person switching to it",
    ),
  );
});

test("a failed start says why and offers Try again", async () => {
  openPanelOn("activity");
  await mountBotChat(
    { computers: [computer()] },
    {
      "botComputers:viewerGrant": () => {
        throw new Error("Not enough free memory to start Planner's computer.");
      },
    },
  );
  const panel = botPanel();
  await waitFor(() => assert.ok(computerCard()));
  fireEvent.click(computerCard()!);
  const alert = await within(panel).findByRole("alert");
  assert.match(alert.textContent ?? "", /Not enough free memory/u);
  assert.ok(within(panel).getByRole("button", { name: "Try again" }));
});

test("Float over chat moves the screen over the chat, and Escape or Dock brings it back to the tab", async () => {
  openPanelOn("computer");
  await mountBotChat({ computers: [computer({ state: "running" })] });
  const panel = botPanel();
  fireEvent.click(await within(panel).findByRole("button", { name: "Float over chat" }));

  const float = await waitFor(() => {
    const element = document.querySelector<HTMLElement>('[data-bot-computer-float="bot-1"]');
    assert.ok(element, "the floating computer");
    return element;
  });
  // The DOM has no chat area to measure, so the frame stays visibility-hidden and roles have no names; find controls by label.
  const labelled = (root: HTMLElement, label: string) => {
    const element = root.querySelector<HTMLElement>(`[aria-label="${label}"]`);
    assert.ok(element, label);
    return element;
  };
  assert.equal(float.getAttribute("aria-roledescription"), "floating computer");
  assert.equal(
    float.getAttribute("data-live-guard"),
    "you",
    "portaled floating computer preserves LiveGuard",
  );
  assert.ok(within(float).getByText("Planner's computer"));
  assert.equal(labelled(float, "Take over").tagName, "BUTTON", "Take over travels with the screen");
  assert.ok(
    float.querySelector(`[data-bot-computer-screen="${VM}"]`),
    "the float streams the screen",
  );
  assert.equal(
    panel.querySelector("[data-bot-computer-screen]"),
    null,
    "and the tab does not stream a second copy",
  );
  assert.ok(within(panel).getByText("Planner's computer is floating over the chat"));

  fireEvent.keyDown(labelled(float, "Move Planner's computer"), { key: "Escape" });
  await waitFor(() => assert.equal(document.querySelector("[data-bot-computer-float]"), null));
  await waitFor(() => assert.ok(panel.querySelector(`[data-bot-computer-screen="${VM}"]`)));

  // Docking from the float reopens the panel on Computer.
  fireEvent.click(within(panel).getByRole("button", { name: "Float over chat" }));
  fireEvent.click(within(panel).getByRole("button", { name: "Back to Planner" }));
  const again = await waitFor(() => {
    const element = document.querySelector<HTMLElement>("[data-bot-computer-float]");
    assert.ok(element);
    return element;
  });
  fireEvent.click(labelled(again, "Dock Planner's computer in the Bot panel"));
  await waitFor(() => assert.equal(selectedView(), "Computer"));
  assert.equal(document.querySelector("[data-bot-computer-float]"), null);
});

test("Open Planner's computer on a sign-in card moves the person into the Computer tab, held for them", async () => {
  const state = { computers: [computer({ state: "running" })] };
  const signIn = {
    botId: "bot-1",
    waitId: "wait-s",
    toolCallId: "tool-s",
    kind: "sign_in" as const,
    action: "Sign in to github.com",
    open: { url: "https://github.com" },
    origin: "https://github.com",
    target: "computer" as const,
    source: "tool" as const,
  };
  const { calls } = await mountBotChat(state, {
    "bots:live:subscribe": () => ({
      ...chatSnapshot(),
      state: { kind: "running", submissionId: "sub-1" },
      handoff: signIn,
    }),
    // As main opens it: the person takes the computer over, then the page opens there.
    "bots:openHandoff": () => {
      state.computers = [computer({ state: "running", controller: "person" })];
      emitBotTestNotification(BOT_COMPUTERS_CHANGED_CHANNEL, status(state.computers));
      return { opened: "computer" };
    },
  });
  assert.equal(botPanel().getAttribute("data-state"), "closed");
  const card = await screen.findByRole("group", { name: "Planner needs you" });
  const open = within(card).getByRole("button", { name: "Take control of Planner’s computer" });
  open.focus();
  await act(async () => fireEvent.click(open));

  await waitFor(() => assert.equal(selectedView(), "Computer"));
  // The person asked for it, so focus follows them there.
  await waitFor(() =>
    assert.equal(
      document.activeElement ===
        within(botPanel()).getByRole("button", { name: "Back to Planner" }),
      true,
    ),
  );
  assert.ok(botPanel().contains(document.activeElement));
  assert.deepEqual(
    calls.filter((call) => call.channel === "bots:openHandoff").map((call) => call.args),
    [[{ botId: "bot-1", waitId: "wait-s" }]],
  );
  assert.ok(
    await within(botPanel()).findByRole("button", { name: "Give back" }),
    "the person holds the computer",
  );
});

test("Finish on your Mac from a phone brings Planner's computer forward here once, without taking focus", async () => {
  const state = { computers: [computer({ state: "running" })] };
  const signIn = {
    botId: "bot-1",
    waitId: "wait-p",
    toolCallId: "tool-p",
    kind: "sign_in" as const,
    action: "Sign in to github.com",
    open: { url: "https://github.com" },
    origin: "https://github.com",
    target: "computer" as const,
    source: "tool" as const,
  };
  const { calls } = await mountBotChat(state, {
    "bots:live:subscribe": () => ({
      ...chatSnapshot(),
      state: { kind: "running", submissionId: "sub-1" },
      handoff: signIn,
    }),
  });
  const card = await screen.findByRole("group", { name: "Planner needs you" });
  within(card).getByRole("button", { name: "Take control of Planner’s computer" }).focus();
  // The card waits while the Bot still has its computer: nothing moves.
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.equal(botPanel().getAttribute("data-state"), "closed");

  // The phone's Open reached main, which took the computer over for the person; nobody pressed Open here.
  act(() => {
    state.computers = [computer({ state: "running", controller: "person" })];
    emitBotTestNotification(BOT_COMPUTERS_CHANGED_CHANNEL, status(state.computers));
  });
  await waitFor(() => assert.equal(selectedView(), "Computer"));
  assert.notEqual(botPanel().getAttribute("data-state"), "closed");
  assert.ok(
    await within(botPanel()).findByRole("button", { name: "Give back" }),
    "the person holds the computer",
  );
  assert.equal(
    botPanel().contains(document.activeElement),
    false,
    "focus stays where the person left it",
  );
  assert.equal(
    calls.some((call) => call.channel === "bots:openHandoff"),
    false,
  );

  // Once shown, a later change for the same card never pulls the panel back to Computer.
  fireEvent.click(within(botPanel()).getByRole("button", { name: "Back to Planner" }));
  fireEvent.click(within(botPanel()).getByRole("tab", { name: "Library" }));
  await waitFor(() => assert.equal(selectedView(), "Library"));
  act(() => {
    state.computers = [computer({ state: "running", controller: "bot" })];
    emitBotTestNotification(BOT_COMPUTERS_CHANGED_CHANNEL, status(state.computers));
  });
  act(() => {
    state.computers = [computer({ state: "running", controller: "person" })];
    emitBotTestNotification(BOT_COMPUTERS_CHANGED_CHANNEL, status(state.computers));
  });
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.equal(selectedView(), "Library");
});

test("Finish on your Mac for a step on Planner's computer brings the computer forward here too", async () => {
  const state = { computers: [computer({ state: "running" })] };
  const step = {
    botId: "bot-1",
    waitId: "wait-a",
    toolCallId: "tool-a",
    kind: "action" as const,
    action: "Approve the payment in the bank app",
    target: "computer" as const,
    source: "tool" as const,
  };
  await mountBotChat(state, {
    "bots:live:subscribe": () => ({
      ...chatSnapshot(),
      state: { kind: "running", submissionId: "sub-1" },
      handoff: step,
    }),
  });
  await screen.findByRole("group", { name: "Planner needs you" });
  assert.equal(botPanel().getAttribute("data-state"), "closed");

  // A phone's Finish on your Mac: main took the computer over for the person.
  act(() => {
    state.computers = [computer({ state: "running", controller: "person" })];
    emitBotTestNotification(BOT_COMPUTERS_CHANGED_CHANNEL, status(state.computers));
  });
  await waitFor(() => assert.equal(selectedView(), "Computer"));
  assert.ok(await within(botPanel()).findByRole("button", { name: "Give back" }));
  assert.equal(
    botPanel().contains(document.activeElement),
    false,
    "focus stays where the person left it",
  );
});

test("reopening a chat whose remembered view still shows a sign-in answered since never pulls the panel to Computer", async () => {
  const state = { computers: [computer({ state: "running" })] };
  const signIn = {
    botId: "bot-1",
    waitId: "wait-r",
    toolCallId: "tool-r",
    kind: "sign_in" as const,
    action: "Sign in to github.com",
    open: { url: "https://github.com" },
    origin: "https://github.com",
    target: "computer" as const,
    source: "tool" as const,
  };
  const running = { kind: "running" as const, submissionId: "sub-1" };
  let subscribe: () => unknown = () => ({ ...chatSnapshot(), state: running, handoff: signIn });
  const { calls } = await mountBotChat(state, { "bots:live:subscribe": () => subscribe() });
  await screen.findByRole("group", { name: "Planner needs you" });

  // Leave the chat; this window remembers its last view for an instant reopen.
  cleanup();
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  // Meanwhile a phone's Finish on your Mac handed the computer to the person, and the card was answered there.
  state.computers = [computer({ state: "running", controller: "person" })];
  let answer: (snapshot: BotLiveSnapshot) => void = () => undefined;
  subscribe = () => new Promise<BotLiveSnapshot>((resolve) => (answer = resolve));
  const statusReads = computerCalls(calls, "botComputers:status").length;
  await mountWithBotRouter(null, { initialPath: "/bots/bot-1/chat", capabilities: MAC });
  await waitFor(() => assert.ok(computerCalls(calls, "botComputers:status").length > statusReads));
  await act(async () => new Promise((resolve) => setTimeout(resolve, 20)));
  assert.equal(botPanel().getAttribute("data-state"), "closed", "a remembered card moves nothing");
  assert.ok(
    screen.getByRole("group", { name: "Planner needs you" }),
    "the remembered view shows at once",
  );

  // The fresh snapshot has no card; it lands inside act so its updates settle before the checks.
  await act(async () => {
    answer({ ...chatSnapshot(), state: running });
    await new Promise((resolve) => setTimeout(resolve, 20));
  });
  assert.equal(screen.queryByRole("group", { name: "Planner needs you" }), null);
  assert.equal(botPanel().getAttribute("data-state"), "closed");
});

test("a shared computer shows its name badge and a live queue banner when another Bot holds it", async () => {
  openPanelOn("computer");
  const sharedRunning = computer({
    vmName: "aiden-vm-shared",
    computerId: "shared",
    computerName: "Shared computer",
    shared: true,
    state: "running",
    controller: "bot",
    activeBotId: "bot-2",
    queuePosition: 1,
  });
  await mountBotChat(
    { computers: [sharedRunning] },
    {
      "bots:list": () => [
        { id: "bot-1", name: "Planner" },
        { id: "bot-2", name: "Researcher" },
      ],
    },
  );
  const panel = botPanel();
  await waitFor(() => {
    const badge = panel.querySelector("[data-bot-computer-name]");
    assert.equal(badge?.textContent, "Shared computer");
  });
  const banner = await waitFor(() => {
    const el = panel.querySelector("[data-bot-computer-queue]");
    assert.ok(el);
    return el;
  });
  assert.equal(banner.textContent, "Waiting for Researcher on Shared computer (queue #1)");
  const readOnlyNotice = panel.querySelector("[data-bot-computer-read-only]");
  assert.equal(readOnlyNotice?.textContent, "Researcher is using it · Click or type to take over");
  const screenEl = panel.querySelector("[data-bot-computer-screen]");
  assert.match(screenEl?.getAttribute("aria-label") ?? "", /Researcher is using it/u);

  // Once taken over by the person, the status line names the shared computer.
  act(() =>
    emitBotTestNotification(
      BOT_COMPUTERS_CHANGED_CHANNEL,
      status([
        {
          ...sharedRunning,
          controller: "person",
          activeBotId: undefined,
          queuePosition: undefined,
        },
      ]),
    ),
  );
  await waitFor(() => assert.ok(within(panel).getByText("You're using Shared computer")));
  assert.equal(panel.querySelector("[data-bot-computer-queue]"), null);
});
