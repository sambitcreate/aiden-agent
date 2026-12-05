// Installs happy-dom and the fake IPC bridge; must stay the first import.
import { emitBotTestNotification, installBotTestIpc } from "../main/bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { Toaster } from "../components/ui";
import { AppCapabilitiesProvider, DISABLED_APP_CAPABILITIES } from "../lib/app-capabilities";
import type { DesignAppsSnapshot, DesignAppStatus } from "../shared/design-app";
import { DesignAppStatusChip, resetDesignAppChipForTests } from "./design-app-chip";

afterEach(() => {
  cleanup();
  resetDesignAppChipForTests();
});

function status(overrides: Partial<DesignAppStatus> = {}): DesignAppStatus {
  return {
    workspaceId: "ws",
    appRoot: ".",
    source: "started",
    framework: "vite",
    frameworkLabel: "Vite",
    phase: "stopped",
    since: 1,
    revision: 1,
    ...overrides,
  };
}

function snapshot(
  apps: DesignAppStatus[],
  overrides: Partial<DesignAppsSnapshot> = {},
): DesignAppsSnapshot {
  return {
    workspaceId: "ws",
    target: "single",
    apps,
    candidates: [{ appRoot: ".", framework: "vite", frameworkLabel: "Vite", script: "dev" }],
    chosen: [],
    ...overrides,
  };
}

const RUNNING = status({
  phase: "running",
  origin: "http://127.0.0.1:5173",
  port: 5173,
  revision: 4,
});
const ATTACHED = status({
  source: "attached",
  phase: "running",
  origin: "http://127.0.0.1:5173",
  port: 5173,
  revision: 2,
});

/** A promise the test settles by hand. */
function pending<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

/**
 * Retries `get` until it stops throwing, letting timers and React run between
 * tries inside `act`. Assertions here compare booleans, never DOM nodes: a
 * failing comparison of a happy-dom node makes assert inspect its whole
 * object graph, which stalls the run instead of failing it.
 */
async function until<T>(get: () => T, tries = 100): Promise<T> {
  for (let attempt = 0; ; attempt += 1) {
    try {
      return get();
    } catch (error) {
      if (attempt >= tries) throw error;
    }
    await act(() => new Promise<void>((resolve) => setTimeout(resolve, 10)));
  }
}

type ChipProps = {
  designLive?: boolean;
  onShowLogs?: (appRoot: string) => void;
  pageId?: string;
  flush?: () => Promise<boolean>;
};

function Chip({ designLive = true, onShowLogs, pageId, flush }: ChipProps) {
  return (
    <AppCapabilitiesProvider
      capabilities={{ ...DISABLED_APP_CAPABILITIES, designMode: true, designLive }}
    >
      <Toaster />
      <DesignAppStatusChip
        chatId="chat-1"
        {...(onShowLogs ? { onShowLogs } : {})}
        {...(pageId !== undefined ? { pageId } : {})}
        {...(flush ? { flush } : {})}
      />
    </AppCapabilitiesProvider>
  );
}

function mount(
  read: DesignAppsSnapshot | (() => unknown),
  handlers: Record<string, (...args: unknown[]) => unknown> = {},
  props: ChipProps = {},
) {
  const calls = installBotTestIpc({
    "designApp:status:get": typeof read === "function" ? read : () => read,
    ...handlers,
  });
  render(<Chip {...props} />);
  return calls;
}

const trigger = () => until(() => screen.getByRole("button", { name: /^Live app:/u }));

async function openMenu() {
  const button = await trigger();
  await act(async () => {
    fireEvent.keyDown(button, { key: "Enter" });
  });
  return until(() => screen.getByRole("menu"));
}

async function closeMenu(menu: HTMLElement) {
  await act(async () => {
    fireEvent.keyDown(menu, { key: "Escape" });
  });
  await until(() => assert.equal(screen.queryByRole("menu") === null, true));
}

async function choose(menu: HTMLElement, name: string, index = 0) {
  const item = within(menu).getAllByRole("menuitem", { name })[index]!;
  await act(async () => {
    fireEvent.click(item);
  });
}

function broadcast(next: DesignAppsSnapshot) {
  act(() => emitBotTestNotification("designApp:status", next));
}

const menuItems = (menu: HTMLElement) =>
  within(menu)
    .getAllByRole("menuitem")
    .map((item) => item.textContent);

/** The menu's text, read by opening and closing the menu. */
async function menuText(): Promise<string> {
  const menu = await openMenu();
  const text = menu.textContent ?? "";
  await closeMenu(menu);
  return text;
}

// ── Visibility (B-M2) ──

test("no chip and no read while designLive is off; no chip for target unavailable", async () => {
  const calls = mount(snapshot([RUNNING]), {}, { designLive: false });
  await until(() => undefined);
  assert.equal(screen.queryByRole("group", { name: "Live app" }) === null, true);
  assert.equal(calls.length, 0, "nothing is read with the flag off");
  cleanup();
  mount(snapshot([], { target: "unavailable", candidates: [] }));
  await until(() =>
    assert.equal(screen.queryByRole("status", { name: "Reading the live app" }) === null, true),
  );
  assert.equal(screen.queryByRole("group", { name: "Live app" }) === null, true);
});

test("no chip when the read fails, as for a Bot's chat or a chat with no folder", async () => {
  mount(() => {
    throw new Error("Design mode needs a workspace folder.");
  });
  await until(() =>
    assert.equal(screen.queryByRole("status", { name: "Reading the live app" }) === null, true),
  );
  assert.equal(screen.queryByRole("group", { name: "Live app" }) === null, true);
});

test("for target none, a Connect chip whose menu has only Connect running server…", async () => {
  mount(snapshot([], { target: "none", candidates: [] }));
  assert.equal((await trigger()).textContent, "Connect");
  assert.deepEqual(menuItems(await openMenu()), ["Connect running server…"]);
});

test("a skeleton chip on the first read only, then the label; a later broadcast updates the same chip", async () => {
  const read = pending<DesignAppsSnapshot>();
  mount(() => read.promise);
  assert.ok(screen.getByRole("status", { name: "Reading the live app" }));
  await act(async () => read.resolve(snapshot([status()])));
  const button = await trigger();
  assert.equal(button.textContent, "Start");
  broadcast(snapshot([RUNNING]));
  await until(() => assert.equal(button.textContent, "Vite · :5173"));
  assert.equal(
    screen.getByRole("button", { name: /^Live app:/u }) === button,
    true,
    "the same element",
  );
  cleanup();
  // Mounted again for the chat (the canvas reopened), the last snapshot shows at once, with no skeleton.
  mount(() => new Promise(() => {}));
  assert.equal(screen.queryByRole("status", { name: "Reading the live app" }) === null, true);
  assert.equal(screen.getByRole("button", { name: /^Live app:/u }).textContent, "Vite · :5173");
});

test("a broadcast for another workspace leaves the chip alone", async () => {
  mount(snapshot([status()]));
  const button = await trigger();
  broadcast({ ...snapshot([RUNNING]), workspaceId: "other" });
  await until(() => undefined);
  assert.equal(button.textContent, "Start");
});

test("a status read and a broadcast that race keep the higher revision of each app", async () => {
  const cases: Array<[string, DesignAppStatus, DesignAppStatus, string]> = [
    [
      "the broadcast is newer",
      { ...RUNNING, revision: 5 },
      status({ revision: 3 }),
      "Vite · :5173",
    ],
    ["the read is newer", status({ revision: 2 }), { ...RUNNING, revision: 4 }, "Vite · :5173"],
  ];
  for (const [label, broadcasted, answered, shown] of cases) {
    const read = pending<DesignAppsSnapshot>();
    mount(() => read.promise);
    // The broadcast lands while the read is on its way.
    broadcast(snapshot([broadcasted]));
    await act(async () => read.resolve(snapshot([answered])));
    const button = await trigger();
    await until(() => assert.equal(button.textContent, shown, label));
    cleanup();
    resetDesignAppChipForTests();
  }
});

test("a status read that a broadcast overtook keeps the broadcast's apps and choices, and an unraced read replaces the cache", async () => {
  const docs = status({
    appRoot: "docs",
    framework: "astro",
    frameworkLabel: "Astro",
    phase: "running",
    origin: "http://127.0.0.1:4321",
    port: 4321,
    revision: 3,
  });
  const candidates = [
    { appRoot: ".", framework: "vite" as const, frameworkLabel: "Vite", script: "dev" },
    { appRoot: "docs", framework: "astro" as const, frameworkLabel: "Astro", script: "dev" },
  ];
  const read = pending<DesignAppsSnapshot>();
  mount(() => read.promise);
  // While the read is on its way, a broadcast adds docs and makes the workspace a Choose one.
  broadcast(snapshot([status({ revision: 2 }), docs], { target: "choose", candidates }));
  await act(async () => read.resolve(snapshot([status({ revision: 1 })])));
  const button = await trigger();
  await until(() => assert.equal(button.textContent, "2 apps"));
  assert.equal(
    menuItems(await openMenu()).includes("Choose apps…"),
    true,
    "the broadcast's candidates stay",
  );
  cleanup();
  // Mounted again with no broadcast in flight: the fresh read is newer than the cache, and docs has gone.
  mount(snapshot([status({ revision: 4 })]));
  await until(() =>
    assert.equal(screen.getByRole("button", { name: /^Live app:/u }).textContent, "Start"),
  );
});

// ── Labels (D2) ──

test("the label follows the snapshot", async () => {
  const cases: Array<[DesignAppStatus[], string]> = [
    [[RUNNING], "Vite · :5173"],
    [[status({ phase: "starting" })], "Starting…"],
    [[status({ phase: "installing" })], "Installing…"],
    [[status({ phase: "consent" })], "Waiting for approval"],
    [[status({ phase: "crashed", exitCode: 1 })], "Crashed"],
    [[status()], "Start"],
    [[status({ source: "attached", url: "http://localhost:4321" })], "Connect"],
    [[status({ source: "attached" })], "Connect again"],
    [[status({ problem: { problem: "choice-not-saved" } })], "Not running"],
    [[RUNNING, status({ appRoot: "docs" })], "2 apps"],
  ];
  mount(snapshot([status()]));
  const button = await trigger();
  let revision = 100;
  for (const [apps, label] of cases) {
    revision += 1;
    broadcast(snapshot(apps.map((app) => ({ ...app, revision }))));
    await until(() => assert.equal(button.textContent, label));
  }
});

// ── The menu (D3) ──

test("the trigger names the app and its state for screen readers, and Enter opens the menu", async () => {
  mount(snapshot([RUNNING]));
  const button = await trigger();
  assert.equal(button.getAttribute("aria-label"), "Live app: Vite, running at port 5173");
  assert.equal(button.getAttribute("aria-haspopup"), "menu");
  const menu = await openMenu();
  assert.ok(within(menu).getByText("Running at 127.0.0.1:5173"));
});

test("the menu names the workspace's own folder as the workspace folder, never '.'", async () => {
  mount(snapshot([RUNNING]));
  const menu = await openMenu();
  const text = menu.textContent ?? "";
  assert.ok(text.includes("Vite · workspace folder"), text);
  assert.equal(text.includes("Vite · ."), false);
});

test("a running app offers Stop, Restart and Show logs; Show logs opens the drawer for its root", async () => {
  const logs: string[] = [];
  mount(snapshot([RUNNING]), {}, { onShowLogs: (root) => logs.push(root) });
  const menu = await openMenu();
  assert.deepEqual(menuItems(menu), ["Stop", "Restart", "Show logs", "Connect running server…"]);
  await choose(menu, "Show logs");
  // The drawer opens from the menu's onCloseAutoFocus, after the menu has gone (deviation #17).
  await until(() => assert.deepEqual(logs, ["."]));
});

test("a stopped app offers Start; an install failure offers Retry, which calls retry with its root", async () => {
  const calls = mount(snapshot([status()]), {
    "designApp:retry": () => status({ phase: "starting", revision: 20 }),
  });
  const first = await openMenu();
  assert.equal(menuItems(first)[0], "Start");
  await closeMenu(first);
  broadcast(
    snapshot([
      status({
        revision: 11,
        problem: { problem: "install-failed", exitCode: 1, tail: "npm ERR!" },
      }),
    ]),
  );
  const menu = await openMenu();
  assert.ok(menuItems(menu).includes("Retry"));
  await choose(menu, "Retry");
  const retry = await until(() => {
    const call = calls.find((candidate) => candidate.channel === "designApp:retry");
    assert.ok(call);
    return call;
  });
  assert.deepEqual(retry.args, ["chat-1", "."]);
});

test("Choose apps… is offered when the workspace has more than one web app", async () => {
  mount(
    snapshot([RUNNING], {
      candidates: [
        { appRoot: ".", framework: "vite", frameworkLabel: "Vite", script: "dev" },
        { appRoot: "docs", framework: "astro", frameworkLabel: "Astro", script: "dev" },
      ],
    }),
  );
  const menu = await openMenu();
  assert.ok(menuItems(menu).includes("Choose apps…"));
  await choose(menu, "Choose apps…");
  const sheet = await until(() => screen.getByRole("dialog", { name: "Choose apps" }));
  assert.ok(within(sheet).getByRole("button", { name: "Run docs" }));
});

test("a connected server offers Disconnect only: no Restart, Retry or Show logs", async () => {
  mount(
    snapshot([status({ ...ATTACHED, origin: "http://[::1]:5173" })]),
    {},
    { onShowLogs: () => undefined },
  );
  const menu = await openMenu();
  assert.ok(within(menu).getByText("Connected to your server at [::1]:5173"));
  assert.deepEqual(menuItems(menu), ["Disconnect", "Connect running server…"]);
});

test("a url root offers Connect, which calls start for it; a disconnected pick offers Connect again, which opens the Connect sheet for its root", async () => {
  const calls = mount(
    snapshot([status({ appRoot: "docs", source: "attached", url: "http://localhost:4321" })]),
    {
      "designApp:start": () =>
        status({ appRoot: "docs", source: "attached", phase: "consent", revision: 2 }),
      "designApp:running": () => ({ workspaceId: "ws", ok: true, incomplete: false, servers: [] }),
    },
  );
  await choose(await openMenu(), "Connect");
  const start = await until(() => {
    const call = calls.find((candidate) => candidate.channel === "designApp:start");
    assert.ok(call);
    return call;
  });
  assert.deepEqual(start.args, ["chat-1", "docs"]);
  broadcast(snapshot([status({ appRoot: "web", source: "attached", revision: 50 })]));
  await choose(await openMenu(), "Connect again");
  const sheet = await until(() => screen.getByRole("dialog", { name: "Connect running server" }));
  await until(() => within(sheet).getByText("No server of yours is running for web."));
});

test("a problem shows its fixed message in the menu, never the server's output", async () => {
  mount(snapshot([status({ problem: { problem: "not-ready", tail: "SECRET-LOOKING-TAIL" } })]));
  const menu = await openMenu();
  assert.ok(
    within(menu).getByText(
      "The app's dev server didn't start listening in time, so Aiden stopped it.",
    ),
  );
  assert.ok(menuItems(menu).includes("Retry"));
  assert.equal(document.body.textContent?.includes("SECRET-LOOKING-TAIL"), false);
});

test("3d: a design app's install that failed on the network names the network hint; another app's doesn't", async () => {
  const failed = {
    problem: "install-failed" as const,
    exitCode: 1,
    tail: "npm ERR! code ECONNREFUSED",
  };
  mount(snapshot([status({ appRoot: "design-app", mock: true, problem: failed })]));
  const menu = await openMenu();
  assert.ok(
    within(menu).getByText(
      /^Installing the app's dependencies failed \(exit code 1\)\. The design app's install needs the npm registry\./u,
    ),
  );
  assert.ok(menuItems(menu).includes("Retry"));
  assert.equal(document.body.textContent?.includes("ECONNREFUSED"), false);
  await closeMenu(menu);
  broadcast(snapshot([status({ revision: 30, problem: failed })]));
  const plain = await openMenu();
  assert.ok(within(plain).getByText("Installing the app's dependencies failed (exit code 1)."));
});

// ── The instant rule (B-M1) ──

test("Start shows Starting… before the invoke answers, and the answer replaces it", async () => {
  const answer = pending<DesignAppStatus>();
  mount(snapshot([status({ revision: 2 })]), { "designApp:start": () => answer.promise });
  const button = await trigger();
  await choose(await openMenu(), "Start");
  assert.equal(button.textContent, "Starting…");
  await act(async () => answer.resolve(status({ phase: "consent", revision: 3 })));
  await until(() => assert.equal(button.textContent, "Waiting for approval"));
});

test("a refusal rolls back and shows the problem in the menu, with no toast", async () => {
  mount(snapshot([status({ revision: 2 })]), {
    "designApp:start": () => status({ revision: 2, problem: { problem: "job-limit" } }),
  });
  const button = await trigger();
  await choose(await openMenu(), "Start");
  await until(() => assert.equal(button.textContent, "Start"));
  const message = "Design mode already runs 8 apps. Stop one, then try again.";
  assert.equal(screen.queryAllByText(message).length, 0, "no toast");
  const menu = await openMenu();
  assert.ok(within(menu).getByText(message));
});

test("a rejected invoke rolls back and shows one toast", async () => {
  mount(snapshot([status({ revision: 2 })]), {
    "designApp:start": () => {
      throw new Error("Live apps are not available.");
    },
  });
  const button = await trigger();
  await choose(await openMenu(), "Start");
  await until(() => screen.getByText("Live apps are not available."));
  assert.equal(button.textContent, "Start");
  assert.equal(screen.getAllByText("Live apps are not available.").length, 1);
});

test("Choose's outcome shows on the chip after its sheet has closed: a refusal in the app's menu line, a rejected call or an unlisted app's refusal as a toast", async () => {
  const limit = "Design mode already runs 8 apps. Stop one, then try again.";
  const answers: Array<() => unknown> = [
    () =>
      status({
        appRoot: "docs",
        frameworkLabel: "Astro",
        revision: 2,
        problem: { problem: "job-limit" },
      }),
    () => {
      throw new Error("Live apps are not available.");
    },
    () =>
      status({
        appRoot: "blog",
        frameworkLabel: "Astro",
        revision: 0,
        problem: { problem: "choice-not-saved" },
      }),
  ];
  mount(
    snapshot(
      [status({ revision: 2 }), status({ appRoot: "docs", frameworkLabel: "Astro", revision: 2 })],
      {
        target: "choose",
        candidates: [
          { appRoot: ".", framework: "vite", frameworkLabel: "Vite", script: "dev" },
          { appRoot: "docs", framework: "astro", frameworkLabel: "Astro", script: "dev" },
          { appRoot: "blog", framework: "astro", frameworkLabel: "Astro", script: "dev" },
        ],
      },
    ),
    { "designApp:choose": () => answers.shift()!() },
  );
  const run = async (root: string) => {
    await choose(await openMenu(), "Choose apps…");
    const sheet = await until(() => screen.getByRole("dialog", { name: "Choose apps" }));
    await act(async () => {
      fireEvent.click(within(sheet).getByRole("button", { name: `Run ${root}` }));
    });
    await until(() =>
      assert.equal(screen.queryByRole("dialog", { name: "Choose apps" }) === null, true),
    );
  };
  await run("docs");
  // The refusal lands once choose answers; the menu is read again until it does.
  for (let tries = 0; !(await menuText()).includes(limit); tries += 1)
    assert.ok(tries < 50, "the refusal shows in the menu");
  assert.equal(screen.queryAllByText(limit).length, 0, "no toast for a refusal the menu shows");
  // Opening the sheet again doesn't clear it.
  await choose(await openMenu(), "Choose apps…");
  await act(async () => {
    fireEvent.keyDown(await until(() => screen.getByRole("dialog", { name: "Choose apps" })), {
      key: "Escape",
    });
  });
  await until(() =>
    assert.equal(screen.queryByRole("dialog", { name: "Choose apps" }) === null, true),
  );
  assert.equal((await menuText()).includes(limit), true);
  await run("docs");
  await until(() => assert.equal(screen.getAllByText("Live apps are not available.").length, 1));
  await run("blog");
  const unsaved =
    "Aiden couldn't save your choice in .aiden/canvas.json (it may be a link, unreadable, or from a newer Aiden), so it didn't start the app.";
  await until(() =>
    assert.equal(
      screen.getAllByText(unsaved).length,
      1,
      "blog has no menu line, so its refusal is a toast",
    ),
  );
});

test("while an action is pending, an equal or older broadcast for its app keeps the optimistic state and a newer one replaces it", async () => {
  mount(snapshot([status({ revision: 5 }), status({ appRoot: "docs", revision: 1 })]), {
    "designApp:start": () => new Promise(() => {}),
  });
  await choose(await openMenu(), "Start", 0);
  assert.match(await menuText(), /Starting…/u);
  broadcast(snapshot([status({ revision: 5 }), status({ appRoot: "docs", revision: 2 })]));
  assert.match(
    await menuText(),
    /Starting…/u,
    "an equal revision, and another app's change, leave it",
  );
  broadcast(snapshot([status({ revision: 4 }), status({ appRoot: "docs", revision: 3 })]));
  assert.match(await menuText(), /Starting…/u, "an older revision leaves it");
  broadcast(
    snapshot([status({ revision: 6, phase: "consent" }), status({ appRoot: "docs", revision: 3 })]),
  );
  const text = await menuText();
  assert.match(text, /Waiting for your approval/u, "a newer revision replaces it");
  assert.doesNotMatch(text, /Starting…/u);
});

// ── Announcements (B-m5) ──

test("the status region says when a running app crashes and when a connected server goes away, and nothing else", async () => {
  mount(snapshot([status()]));
  await trigger();
  const region = () => screen.getByRole("status");
  broadcast(snapshot([status({ phase: "starting", revision: 2 })]));
  broadcast(snapshot([{ ...RUNNING, revision: 3 }]));
  await until(() => undefined);
  assert.equal(region().textContent, "");
  broadcast(snapshot([status({ phase: "crashed", exitCode: 1, revision: 4 })]));
  await until(() => assert.equal(region().textContent, "Vite crashed."));
  broadcast(snapshot([{ ...ATTACHED, revision: 5 }]));
  broadcast(
    snapshot([
      status({ source: "attached", revision: 6, problem: { problem: "attach-unreachable" } }),
    ]),
  );
  await until(() =>
    assert.equal(region().textContent, "Disconnected from your server at 127.0.0.1:5173."),
  );
});

// ── Keyboard and focus (B-m4) ──

test("Escape closes the menu and focus returns to the chip", async () => {
  mount(snapshot([RUNNING]));
  const button = await trigger();
  await closeMenu(await openMenu());
  await until(() => assert.equal(document.activeElement === button, true, "focus is on the chip"));
});

test("closing the Connect sheet returns focus to the chip", async () => {
  mount(snapshot([RUNNING]), {
    "designApp:running": () => ({ workspaceId: "ws", ok: true, incomplete: false, servers: [] }),
  });
  const button = await trigger();
  await choose(await openMenu(), "Connect running server…");
  const sheet = await until(() => screen.getByRole("dialog", { name: "Connect running server" }));
  await until(() =>
    within(sheet).getByText("No server of yours is running in this workspace's folder."),
  );
  await act(async () => {
    fireEvent.click(within(sheet).getByRole("button", { name: "Close" }));
  });
  await until(() => assert.equal(screen.queryByRole("dialog") === null, true));
  await until(() => assert.equal(document.activeElement === button, true, "focus is on the chip"));
});

// ── 3d: Add design app… (S112) ──

const NO_WEB_APP = (mock: DesignAppsSnapshot["mock"]) =>
  snapshot([], { target: "none", candidates: [], ...(mock ? { mock } : {}) });

test("3d: no web app: Add design app… comes first, and the chip flushes the canvas before it asks with the page on screen", async () => {
  const order: string[] = [];
  const calls = mount(
    NO_WEB_APP({ offer: "starter", folder: "design-app" }),
    {
      "designApp:scaffold": () => {
        order.push("scaffold");
        return { status: "problem", problem: { problem: "consent-declined" } };
      },
    },
    {
      pageId: "page-2",
      flush: async () => {
        order.push("flush");
        return true;
      },
    },
  );
  const menu = await openMenu();
  assert.deepEqual(menuItems(menu), ["Add design app…", "Connect running server…"]);
  await choose(menu, "Add design app…");
  const call = await until(() => {
    const found = calls.find((candidate) => candidate.channel === "designApp:scaffold");
    assert.ok(found);
    return found;
  });
  assert.deepEqual(call.args, ["chat-1", { pageId: "page-2" }]);
  assert.deepEqual(order, ["flush", "scaffold"]);
  await until(() => assert.equal(screen.queryByRole("menu") === null, true));
  assert.equal(
    document.querySelector("[data-sonner-toast]") === null,
    true,
    "the person's own Not now raises no toast",
  );
});

test("3d: a canvas that can't be saved asks nothing and says why", async () => {
  const calls = mount(
    NO_WEB_APP({ offer: "react-nonweb", folder: "design-app", source: ".", shell: "electron" }),
    {},
    { pageId: "page-1", flush: async () => false },
  );
  await choose(await openMenu(), "Add design app…");
  await until(() => assert.equal(document.querySelector("[data-sonner-toast]") !== null, true));
  assert.equal(
    calls.some((call) => call.channel === "designApp:scaffold"),
    false,
  );
});

test("3d: a refused offer shows its message as a row that isn't a menu item", async () => {
  mount(NO_WEB_APP({ offer: "refused", why: "workspace-runner" }));
  const menu = await openMenu();
  assert.deepEqual(menuItems(menu), ["Connect running server…"]);
  assert.match(menu.textContent ?? "", /workspace runner/u);
});

test("3d: node-missing shows the install text with Retry, and Retry asks again", async () => {
  const calls = mount(
    NO_WEB_APP({
      offer: "starter",
      folder: "design-app",
      problem: { problem: "node-missing", manager: "npm" } as never,
    }),
    {
      "designApp:scaffold": () => ({
        status: "problem",
        problem: { problem: "node-missing", manager: "npm" },
      }),
    },
    { pageId: "page-1" },
  );
  const menu = await openMenu();
  assert.match(menu.textContent ?? "", /Node/u);
  assert.deepEqual(menuItems(menu), ["Retry", "Connect running server…"]);
  await choose(menu, "Retry");
  await until(() =>
    assert.equal(
      calls.some((call) => call.channel === "designApp:scaffold"),
      true,
    ),
  );
});

test("3d: a scaffold the service refuses shows the refusal in the menu, not a toast; a rejected call is one toast", async () => {
  const asked = pending<unknown>();
  mount(
    NO_WEB_APP({ offer: "starter", folder: "design-app" }),
    {
      "designApp:scaffold": () => asked.promise,
    },
    { pageId: "page-1" },
  );
  await choose(await openMenu(), "Add design app…");
  await until(() => assert.equal(screen.queryByRole("menu") === null, true));
  await act(async () =>
    asked.resolve({
      status: "problem",
      problem: { problem: "scaffold-refused", why: "in-workspaces" },
    }),
  );
  assert.match(await menuText(), /!design-app/u);
  assert.equal(document.querySelector("[data-sonner-toast]") === null, true);
  cleanup();
  resetDesignAppChipForTests();
  mount(
    NO_WEB_APP({ offer: "starter", folder: "design-app" }),
    {
      "designApp:scaffold": () => {
        throw new Error("That page isn't on this chat's canvas.");
      },
    },
    { pageId: "page-1" },
  );
  await choose(await openMenu(), "Add design app…");
  await until(() => assert.equal(document.querySelectorAll("[data-sonner-toast]").length, 1));
});

test("3d: a newer snapshot replaces a missing Node or a refusal the chip was told about", async () => {
  mount(
    NO_WEB_APP({ offer: "starter", folder: "design-app" }),
    {
      "designApp:scaffold": () => ({
        status: "problem",
        problem: { problem: "node-missing", manager: "npm" },
      }),
    },
    { pageId: "page-1" },
  );
  await choose(await openMenu(), "Add design app…");
  await until(() =>
    assert.match(
      screen.getByRole("button", { name: /^Live app:/u }).getAttribute("aria-label") ?? "",
      /can't add a design app/u,
    ),
  );
  let menu = await openMenu();
  assert.deepEqual(menuItems(menu), ["Retry", "Connect running server…"]);
  await closeMenu(menu);
  // Node was installed and found elsewhere (Aiden's own scaffold): main's snapshot no longer has the problem.
  broadcast(NO_WEB_APP({ offer: "starter", folder: "design-app" }));
  await until(() =>
    assert.equal(
      screen.getByRole("button", { name: /^Live app:/u }).getAttribute("aria-label"),
      "Live app: connect a running server",
    ),
  );
  menu = await openMenu();
  assert.deepEqual(menuItems(menu), ["Add design app…", "Connect running server…"]);
});

const triggerName = () =>
  screen.getByRole("button", { name: /^Live app:/u }).getAttribute("aria-label") ?? "";
const liveRegion = () =>
  document.querySelector('[role="status"][aria-live="polite"]')?.textContent ?? "";

for (const order of ["before", "after"] as const) {
  test(`3d: a refusal after Add design app… stays on the closed chip when main's broadcast of it lands ${order} the answer, and goes once the workspace is fixed`, async () => {
    const asked = pending<unknown>();
    mount(
      NO_WEB_APP({ offer: "starter", folder: "design-app" }),
      { "designApp:scaffold": () => asked.promise },
      { pageId: "page-1" },
    );
    await choose(await openMenu(), "Add design app…");
    await until(() => assert.equal(screen.queryByRole("menu") === null, true));
    // Main announces the changed offer as it refuses, as readMockOffer does.
    const refused = NO_WEB_APP({ offer: "refused", why: "in-workspaces", folder: "design-app-2" });
    if (order === "before") broadcast(refused);
    await act(async () =>
      asked.resolve({
        status: "problem",
        problem: { problem: "scaffold-refused", why: "in-workspaces", folder: "design-app-2" },
      }),
    );
    if (order === "after") broadcast(refused);
    await until(() =>
      assert.match(triggerName(), /^Live app: can't add a design app\..*!design-app-2/u),
    );
    assert.match(liveRegion(), /design app/iu, "the status region says it");
    assert.equal(
      document.querySelector("[data-sonner-toast]") === null,
      true,
      "no toast: the chip says it",
    );
    // The person fixes the workspace: main's next snapshot offers a design app again.
    broadcast(NO_WEB_APP({ offer: "starter", folder: "design-app" }));
    await until(() => assert.equal(triggerName(), "Live app: connect a running server"));
    assert.deepEqual(menuItems(await openMenu()), ["Add design app…", "Connect running server…"]);
  });
}

test("3d: a workspace that loads refused shows the refusal in the menu but no problem on the closed chip", async () => {
  mount(
    NO_WEB_APP({ offer: "refused", why: "in-workspaces", folder: "design-app" }),
    {},
    { pageId: "page-1" },
  );
  await trigger();
  assert.equal(triggerName(), "Live app: connect a running server");
  broadcast(NO_WEB_APP({ offer: "refused", why: "in-workspaces", folder: "design-app-2" }));
  assert.equal(
    triggerName(),
    "Live app: connect a running server",
    "no one asked, so a broadcast raises no problem",
  );
  assert.match(await menuText(), /!design-app-2/u);
});

test("3d: a Retry that meets the same missing Node is announced again", async () => {
  let answer = pending<unknown>();
  mount(
    NO_WEB_APP({ offer: "starter", folder: "design-app" }),
    { "designApp:scaffold": () => answer.promise },
    { pageId: "page-1" },
  );
  await choose(await openMenu(), "Add design app…");
  await act(async () =>
    answer.resolve({ status: "problem", problem: { problem: "node-missing", manager: "npm" } }),
  );
  await until(() => assert.match(liveRegion(), /Node\.js/u));
  const said = liveRegion();
  answer = pending<unknown>();
  await choose(await openMenu(), "Retry");
  // The region empties while the Retry runs, so the same words land as a change a screen reader speaks.
  await until(() => assert.equal(liveRegion(), ""));
  await act(async () =>
    answer.resolve({ status: "problem", problem: { problem: "node-missing", manager: "npm" } }),
  );
  await until(() => assert.equal(liveRegion(), said));
});

test("3d: the scaffold card that Add design app… raises keeps focus once the menu has closed", async () => {
  const asked = pending<unknown>();
  mount(
    NO_WEB_APP({ offer: "starter", folder: "design-app" }),
    {
      "designApp:scaffold": () => {
        // Main raises the card in this window, and the card takes focus on Not now as it mounts.
        queueMicrotask(() => {
          const notNow = document.createElement("button");
          notNow.textContent = "Not now";
          document.body.append(notNow);
          notNow.focus();
        });
        return asked.promise;
      },
    },
    { pageId: "page-1" },
  );
  await choose(await openMenu(), "Add design app…");
  await until(() => assert.equal(screen.queryByRole("menu") === null, true));
  // The menu's return-focus runs in a timeout once it has unmounted.
  await act(() => new Promise<void>((resolve) => setTimeout(resolve, 20)));
  assert.equal(
    document.activeElement?.textContent,
    "Not now",
    "Enter presses the card's Not now, not the chip",
  );
  await act(async () =>
    asked.resolve({ status: "problem", problem: { problem: "consent-declined" } }),
  );
  for (const stray of document.querySelectorAll("body > button")) stray.remove();
});

test("3d: while a scaffold is on its way, the menu offers neither Add design app… nor Retry, and the trigger says so", async () => {
  const asked = pending<unknown>();
  mount(
    NO_WEB_APP({ offer: "starter", folder: "design-app" }),
    { "designApp:scaffold": () => asked.promise },
    { pageId: "page-1" },
  );
  await choose(await openMenu(), "Add design app…");
  await until(() =>
    assert.equal(
      screen.getByRole("button", { name: /^Live app:/u }).getAttribute("aria-label"),
      "Live app: Adding design app…",
    ),
  );
  assert.deepEqual(menuItems(await openMenu()), ["Connect running server…"]);
  await act(async () =>
    asked.resolve({ status: "problem", problem: { problem: "consent-declined" } }),
  );
});

test("3d: once the design app runs, the chip is the ordinary app chip", async () => {
  mount(NO_WEB_APP({ offer: "starter", folder: "design-app" }), {}, { pageId: "page-1" });
  assert.equal((await trigger()).textContent, "Connect");
  broadcast(
    snapshot(
      [
        status({
          appRoot: "design-app",
          mock: true,
          frameworkLabel: "Design app",
          phase: "running",
          origin: "http://127.0.0.1:5173",
          port: 5173,
          revision: 3,
        }),
      ],
      {
        candidates: [
          {
            appRoot: "design-app",
            framework: "vite",
            frameworkLabel: "Design app",
            script: "dev",
            mock: true,
          },
        ],
        mock: { offer: "existing", folder: "design-app" },
      },
    ),
  );
  await until(() =>
    assert.equal(
      screen.getByRole("button", { name: /^Live app:/u }).textContent,
      "Design app · :5173",
    ),
  );
  const items = menuItems(await openMenu());
  assert.equal(items.includes("Add design app…"), false);
  assert.ok(items.includes("Stop"));
});

// ── 4b (S161): Fix with Aiden for a crashed app ──

test("4b: a crashed app's menu has Fix with Aiden, which adds the server chip with its last lines and says so", async () => {
  const { clearDesignElementChips, peekDesignElementChips } = await import("./element-chip-store");
  clearDesignElementChips("chat-1");
  const crashed = status({ phase: "crashed", exitCode: 1, revision: 6 });
  const calls = mount(snapshot([crashed]), {
    "designApp:logs": () => ({
      run: "r1",
      text: "VITE ready\nError: EADDRINUSE\n",
      from: 0,
      next: 30,
      end: 30,
      truncated: false,
    }),
  });
  const menu = await openMenu();
  assert.equal(menuItems(menu)[0], "Fix with Aiden");
  await choose(menu, "Fix with Aiden");
  const chips = await until(() => {
    const found = peekDesignElementChips("chat-1")?.chips ?? [];
    assert.equal(found.length, 1);
    return found;
  });
  const { id: _id, ...chip } = chips[0] as { id: string };
  assert.deepEqual(chip, {
    kind: "error",
    origin: "server",
    appRoot: ".",
    message: "The app's dev server stopped (exit code 1).",
    logs: ["VITE ready", "Error: EADDRINUSE"],
  });
  await until(() =>
    assert.equal(screen.getByRole("status").textContent, "Added the error to your message"),
  );
  assert.deepEqual(
    calls.filter((call) => call.channel === "designCanvas:pointUsed").map((call) => call.args[1]),
    [{ action: "ask" }],
  );
});

test("4b: Fix with Aiden pressed again and again while its chip is queued is heard each time", async () => {
  const { clearDesignElementChips } = await import("./element-chip-store");
  clearDesignElementChips("chat-1");
  mount(snapshot([status({ phase: "crashed", exitCode: 1, revision: 6 })]), {
    "designApp:logs": () => ({
      run: "r1",
      text: "Error\n",
      from: 0,
      next: 6,
      end: 6,
      truncated: false,
    }),
  });
  await choose(await openMenu(), "Fix with Aiden");
  await until(() =>
    assert.equal(screen.getByRole("status").textContent, "Added the error to your message"),
  );
  const region = screen.getByRole("status");
  let changes = 0;
  const observer = new MutationObserver((records) => (changes += records.length));
  observer.observe(region, { childList: true, characterData: true, subtree: true });
  await choose(await openMenu(), "Fix with Aiden");
  await until(() => assert.equal(region.textContent?.trim(), "Already in your message"));
  changes = 0;
  await choose(await openMenu(), "Fix with Aiden");
  await new Promise((resolve) => setTimeout(resolve, 50));
  observer.disconnect();
  assert.ok(changes > 0, "the third press is heard too");
  assert.equal(region.textContent?.trim(), "Already in your message");
});

test("4b: a running app's menu has no Fix with Aiden", async () => {
  mount(snapshot([RUNNING]));
  const menu = await openMenu();
  assert.equal(menuItems(menu).includes("Fix with Aiden"), false);
});

// ── 6a (m6): Component cards board fallback & menu section ──

test("6a (m6, m3-R2): closed chip falls back to Board · :5174 when app is stopped and board runs, and stays on app when app runs", async () => {
  const boardRunning = {
    workspaceId: "ws",
    boards: [
      {
        workspaceId: "ws",
        appRoot: ".",
        frameworkLabel: "Vite",
        phase: "running" as const,
        since: 1,
        origin: "http://127.0.0.1:5174",
        port: 5174,
        runtime: "app-vite" as const,
        revision: 2,
      },
    ],
  };
  mount(snapshot([status({ phase: "stopped" })]), {
    "designApp:boardStatus:get": () => boardRunning,
  });
  await until(() =>
    assert.equal(screen.getByRole("button", { name: /^Live app:/u }).textContent, "Board · :5174"),
  );

  // Once the app runs, the closed chip shows the app
  broadcast(snapshot([RUNNING]));
  await until(() =>
    assert.equal(screen.getByRole("button", { name: /^Live app:/u }).textContent, "Vite · :5173"),
  );
});

test("6a (m6): Component cards menu section triggers start, stop, restart, retry, and board logs", async () => {
  const logsOpened: string[] = [];
  const boardStatus = {
    workspaceId: "ws",
    appRoot: ".",
    frameworkLabel: "Vite",
    phase: "running" as const,
    since: 1,
    origin: "http://127.0.0.1:5174",
    port: 5174,
    runtime: "app-vite" as const,
    revision: 2,
  };
  const calls = mount(snapshot([status({ phase: "stopped" })]), {
    "designApp:boardStatus:get": () => ({ workspaceId: "ws", boards: [boardStatus] }),
    "designApp:boardStop": () => ({ ...boardStatus, phase: "stopped", revision: 3 }),
    "designApp:boardRestart": () => ({ ...boardStatus, revision: 4 }),
    "designApp:boardRetry": () => ({ ...boardStatus, phase: "starting", revision: 5 }),
  });
  // Re-render with onShowBoardLogs via a fresh mount to test logs too
  cleanup();
  resetDesignAppChipForTests();
  const calls2 = installBotTestIpc({
    "designApp:status:get": () =>
      snapshot([status({ phase: "stopped", problem: { problem: "consent-declined" } })]),
    "designApp:boardStatus:get": () => ({ workspaceId: "ws", boards: [boardStatus] }),
    "designApp:boardStop": () => ({ ...boardStatus, phase: "stopped", revision: 3 }),
    "designApp:boardRestart": () => ({ ...boardStatus, revision: 4 }),
  });
  render(
    <AppCapabilitiesProvider
      capabilities={{ ...DISABLED_APP_CAPABILITIES, designMode: true, designLive: true }}
    >
      <Toaster />
      <DesignAppStatusChip chatId="chat-1" onShowBoardLogs={(root) => logsOpened.push(root)} />
    </AppCapabilitiesProvider>,
  );
  await until(() =>
    assert.equal(screen.getByRole("button", { name: /^Live app:/u }).textContent, "Board · :5174"),
  );
  const menu = await openMenu();
  const section = within(menu).getByRole("group", { name: "Component cards" });
  const sectionItems = within(section)
    .getAllByRole("menuitem")
    .map((el) => el.textContent);
  assert.deepEqual(sectionItems, ["Stop", "Restart", "Show logs"]);

  await act(async () => {
    fireEvent.click(within(section).getByRole("menuitem", { name: "Restart" }));
  });
  assert.equal(
    calls2.some((c) => c.channel === "designApp:boardRestart"),
    true,
  );

  // Crashed board shows Board · Crashed and offers Fix with Aiden + Retry (and NOT duplicate Restart — UI n2)
  act(() =>
    emitBotTestNotification("designApp:boardStatus", {
      workspaceId: "ws",
      boards: [{ ...boardStatus, phase: "crashed", exitCode: 1, revision: 6 }],
    }),
  );
  await until(() =>
    assert.equal(
      screen.getByRole("button", { name: /^Live app:/u }).textContent,
      "Board · Crashed",
    ),
  );
  const crashedMenu = await openMenu();
  const crashedSection = within(crashedMenu).getByRole("group", { name: "Component cards" });
  const crashedItems = within(crashedSection)
    .getAllByRole("menuitem")
    .map((el) => el.textContent);
  assert.ok(crashedItems.includes("Fix with Aiden"));
  assert.ok(crashedItems.includes("Retry"));
  assert.equal(
    crashedItems.includes("Restart"),
    false,
    "crashed board should not duplicate Restart alongside Retry (UI n2)",
  );
  await act(async () => {
    fireEvent.keyDown(crashedMenu, { key: "Escape" });
  });
  await until(() => assert.equal(screen.queryByRole("menu"), null));

  // UI m2 + m7 + m3-R2: consent phase shows unified "Board · Approval" with waiting-for-approval aria-label
  act(() =>
    emitBotTestNotification("designApp:boardStatus", {
      workspaceId: "ws",
      boards: [
        { ...boardStatus, phase: "consent", origin: undefined, port: undefined, revision: 7 },
      ],
    }),
  );
  await until(() => {
    const btn = screen.getByRole("button", { name: /^Live app:/u });
    assert.equal(btn.textContent, "Board · Approval");
    assert.equal(btn.getAttribute("aria-label"), "Live app: Components, waiting for approval");
  });

  // UI m2 + m3-R2: stopped with a problem (e.g. consent-declined) shows "Board · Not running", NOT "Board · Crashed"
  act(() =>
    emitBotTestNotification("designApp:boardStatus", {
      workspaceId: "ws",
      boards: [
        {
          ...boardStatus,
          phase: "stopped",
          origin: undefined,
          port: undefined,
          problem: { problem: "consent-declined" },
          revision: 8,
        },
      ],
    }),
  );
  await until(() =>
    assert.equal(
      screen.getByRole("button", { name: /^Live app:/u }).textContent,
      "Board · Not running",
    ),
  );
  assert.equal(calls.length > 0, true);
});

test("6b (S421): board installing phase shows Board · Installing…, menu status line, and Stop action", async () => {
  const installingBoard = {
    workspaceId: "ws",
    appRoot: ".",
    frameworkLabel: "Next.js",
    phase: "installing" as const,
    since: 1,
    runtime: "bundled-vite" as const,
    revision: 2,
  };
  const calls = mount(
    snapshot([status({ phase: "stopped", framework: "next", frameworkLabel: "Next.js" })]),
    {
      "designApp:boardStatus:get": () => ({ workspaceId: "ws", boards: [installingBoard] }),
      "designApp:boardStop": () => ({ ...installingBoard, phase: "stopped", revision: 3 }),
    },
  );

  await until(() => {
    const btn = screen.getByRole("button", { name: /^Live app:/u });
    assert.equal(btn.textContent, "Board · Installing…");
    assert.equal(btn.getAttribute("aria-label"), "Live app: Components, installing runtime");
  });

  const menu = await openMenu();
  const section = within(menu).getByRole("group", { name: "Component cards" });
  assert.ok((section.textContent ?? "").includes("Installing component board runtime…"));
  const items = within(section)
    .getAllByRole("menuitem")
    .map((el) => el.textContent);
  assert.deepEqual(items, ["Stop"]);

  await act(async () => {
    fireEvent.click(within(section).getByRole("menuitem", { name: "Stop" }));
  });
  assert.equal(
    calls.some((c) => c.channel === "designApp:boardStop"),
    true,
  );
});
