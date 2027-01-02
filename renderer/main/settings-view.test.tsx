import "./bots/test-dom";
import assert from "node:assert/strict";
import { afterEach, test } from "node:test";
import * as React from "react";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import {
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  Outlet,
  RouterProvider,
  useNavigate,
} from "@tanstack/react-router";
import {
  availableSettingsPages,
  matchingSettingsSections,
  pageFor,
  parseSettingsSearch,
  resolveSettingsSection,
  settingsLocation,
  SETTINGS_SECTIONS,
  type SettingsCapabilities,
  type SettingsSection,
} from "../lib/settings-section";
import { SettingsSidebar } from "../components/settings/settings-sidebar";
import {
  SettingsDirtyContext,
  SettingsPageTabs,
  useSettingsDirtyState,
  type SettingsDirtyRegistry,
} from "../components/settings/settings-page";
import { AlertDialog } from "../components/ui";
import { CompactionBudgetSettings } from "../components/settings/compaction-budget-settings";

afterEach(cleanup);

const FULL_CAPABILITIES: SettingsCapabilities = {
  computerUse: true,
  devices: true,
  botComputers: true,
  hooks: true,
  mcpServer: true,
  geminiLive: true,
  bots: true,
};

const LINUX_CAPABILITIES: SettingsCapabilities = {
  computerUse: false,
  devices: false,
  botComputers: false,
  hooks: true,
  mcpServer: true,
  geminiLive: true,
  bots: true,
};

const TEST_DESCRIPTIONS = Object.fromEntries(
  SETTINGS_SECTIONS.map((id) => [
    id,
    id === "limits"
      ? "Choose how long chats stay manageable, how replies wait out usage limits, and how much chats and Bots may spend."
      : "",
  ]),
) as Record<SettingsSection, string>;

async function mountSettingsSidebar(
  initialSection: SettingsSection = "providers",
  capabilities: SettingsCapabilities = FULL_CAPABILITIES,
) {
  const history = createMemoryHistory({
    initialEntries: ["/", `/settings?section=${initialSection}`],
  });

  const rootRoute = createRootRoute({ component: () => <Outlet /> });
  const indexRoute = createRoute({
    getParentRoute: () => rootRoute,
    path: "/",
    component: () => <div>Home</div>,
  });
  const settingsRoute = createRoute({
    getParentRoute: () => rootRoute,
    path: "/settings",
    validateSearch: parseSettingsSearch,
    component: function SettingsSidebarRoute() {
      const navigate = useNavigate();
      const [search, setSearch] = React.useState("");
      const { section: requested } = settingsRoute.useSearch();
      const section = resolveSettingsSection(requested, capabilities);
      const pages = availableSettingsPages(capabilities);
      const activePage = pages.find((page) => page.id === pageFor(section).id)!;
      const query = search.trim().toLocaleLowerCase();
      const rows = pages.flatMap((page) => {
        const targets = matchingSettingsSections(page, query, (item) => TEST_DESCRIPTIONS[item]);
        return targets.length > 0 ? [{ page, target: targets[0]!, targets }] : [];
      });
      return (
        <SettingsSidebar
          search={search}
          onSearchChange={setSearch}
          rows={rows}
          activePageId={activePage.id}
          activeSection={section}
          onSelect={(next) => void navigate({ ...settingsLocation(next), replace: true })}
          onCompactSelect={() => {}}
          onBack={() => history.back()}
        />
      );
    },
  });

  const router = createRouter({
    routeTree: rootRoute.addChildren([indexRoute, settingsRoute]),
    history,
  });
  await router.load();

  await act(async () => {
    render(<RouterProvider router={router} />);
  });

  const searchInput = await screen.findByLabelText("Search settings");
  return { router, history, searchInput };
}

function searchOptions(): HTMLElement[] {
  return screen.getAllByRole("option");
}

test("browse mode shows all 12 settings pages without listbox semantics or nested rows", async () => {
  const { searchInput } = await mountSettingsSidebar("providers");

  assert.equal(screen.getByRole("combobox", { name: "Search settings" }), searchInput);
  assert.equal(searchInput.getAttribute("aria-autocomplete"), "list");
  assert.equal(searchInput.getAttribute("aria-expanded"), "false");
  assert.equal(searchInput.getAttribute("aria-controls"), null);
  assert.equal(searchInput.getAttribute("aria-activedescendant"), null);
  assert.equal(screen.queryByRole("listbox"), null);
  const nav = screen.getByRole("navigation", { name: "Settings" });
  const buttons = nav.querySelectorAll("button");
  assert.equal(buttons.length, 12);
  assert.equal(screen.queryByRole("button", { name: "Experiments" }), null);
});

test("searching 'chat bubbles' surfaces Experiments under Preferences and Enter opens it as an anchor", async () => {
  const { router, history, searchInput } = await mountSettingsSidebar("providers");
  const initialHistoryLength = history.length;

  fireEvent.change(searchInput, { target: { value: "chat bubbles" } });

  const options = searchOptions();
  const experimentsIndex = options.findIndex((option) =>
    /Experiments.*Section/u.test(option.textContent ?? ""),
  );
  assert.ok(experimentsIndex >= 0, "Experiments anchor appears in search results");
  for (let step = 0; step < experimentsIndex; step += 1) {
    fireEvent.keyDown(searchInput, { key: "ArrowDown" });
  }
  assert.equal(options[experimentsIndex]?.getAttribute("aria-selected"), "true");

  fireEvent.keyDown(searchInput, { key: "Enter" });

  await waitFor(() => {
    assert.equal(router.state.location.search.section, "experiments");
  });
  assert.equal(typeof router.state.location.state.aidenSettingsAnchor, "number");
  assert.equal(history.length, initialHistoryLength);
});

test("searching 'open links' surfaces Links under Preferences and Enter opens it with replace navigation", async () => {
  const { router, history, searchInput } = await mountSettingsSidebar("providers");
  const initialHistoryLength = history.length;

  fireEvent.change(searchInput, { target: { value: "open links" } });

  const listbox = screen.getByRole("listbox", { name: "Settings search results" });
  assert.ok(listbox);
  assert.equal(screen.getByRole("combobox", { name: "Search settings" }), searchInput);
  assert.equal(searchInput.getAttribute("aria-autocomplete"), "list");
  assert.equal(searchInput.getAttribute("aria-expanded"), "true");
  assert.equal(searchInput.getAttribute("aria-controls"), listbox.id);
  assert.equal(listbox.querySelectorAll('button:not([role="option"])').length, 0);

  const options = searchOptions();
  assert.equal(options.length, 1);
  assert.equal(options[0].getAttribute("tabindex"), "-1");
  assert.equal(options[0].getAttribute("aria-label"), "Preferences: Links, Section");
  assert.match(options[0].textContent ?? "", /Links.*Section/u);
  assert.equal(options[0].getAttribute("aria-selected"), "true");
  assert.equal(searchInput.getAttribute("aria-activedescendant"), options[0].id);

  const liveRegion = document.querySelector('[role="status"][aria-live="polite"]');
  assert.equal(liveRegion?.textContent, "1 matching setting");

  fireEvent.keyDown(searchInput, { key: "Enter" });

  await waitFor(() => {
    assert.equal(router.state.location.search.section, "links");
  });
  assert.equal(typeof router.state.location.state.aidenSettingsAnchor, "number");
  assert.equal(
    history.length,
    initialHistoryLength,
    "opening a match replaces the settings history entry",
  );
});

test("searching 'bot' surfaces Bots, Bot computers, and Bot bubbles under Devices & Bots with MatchText highlights and arrow-key navigation", async () => {
  const { router, history, searchInput } = await mountSettingsSidebar("providers");
  const initialHistoryLength = history.length;

  fireEvent.change(searchInput, { target: { value: "bot" } });

  const listbox = screen.getByRole("listbox");
  assert.equal(listbox.querySelectorAll('button:not([role="option"])').length, 0);

  const options = searchOptions();
  assert.ok(options.every((option) => option.getAttribute("tabindex") === "-1"));
  const labels = options.map((option) => option.textContent ?? "");
  assert.ok(labels.some((text) => /^Bots.*Tab$/u.test(text)));
  assert.ok(labels.some((text) => /Bot computers.*Tab/u.test(text)));
  assert.ok(labels.some((text) => /Bot bubbles.*Section/u.test(text)));

  // Matched substrings are highlighted with <mark> inside the listbox.
  const marks = [...listbox.querySelectorAll("mark")].map((mark) => mark.textContent);
  assert.ok(marks.length >= 3);
  assert.ok(marks.every((text) => text?.toLocaleLowerCase() === "bot"));

  // Live region announces the total count of matching settings.
  const liveRegion = document.querySelector('[role="status"][aria-live="polite"]');
  assert.equal(liveRegion?.textContent, `${options.length} matching settings`);

  // Step down to Bots tab and open it with Enter.
  const botsIndex = labels.findIndex((text) => /^Bots.*Tab$/u.test(text));
  assert.ok(botsIndex >= 0);
  for (let step = 0; step < botsIndex; step += 1) {
    fireEvent.keyDown(searchInput, { key: "ArrowDown" });
  }
  assert.equal(options[botsIndex].getAttribute("aria-selected"), "true");
  assert.equal(searchInput.getAttribute("aria-activedescendant"), options[botsIndex].id);

  fireEvent.keyDown(searchInput, { key: "Enter" });
  await waitFor(() => {
    assert.equal(router.state.location.search.section, "bots");
  });
  assert.equal(history.length, initialHistoryLength);

  // Step down to Bot computers and open it with Enter.
  const botComputersIndex = labels.findIndex((text) => /Bot computers.*Tab/u.test(text));
  assert.equal(botComputersIndex, botsIndex + 1);
  fireEvent.keyDown(searchInput, { key: "ArrowDown" });
  assert.equal(options[botComputersIndex].getAttribute("aria-selected"), "true");
  fireEvent.keyDown(searchInput, { key: "Enter" });
  await waitFor(() => {
    assert.equal(router.state.location.search.section, "botComputers");
  });

  // Step down once more to Bot bubbles anchor and open it with Enter.
  const botBubblesIndex = labels.findIndex((text) => /Bot bubbles.*Section/u.test(text));
  assert.equal(botBubblesIndex, botComputersIndex + 1);
  fireEvent.keyDown(searchInput, { key: "ArrowDown" });
  assert.equal(options[botBubblesIndex].getAttribute("aria-selected"), "true");
  fireEvent.keyDown(searchInput, { key: "Enter" });
  await waitFor(() => {
    assert.equal(router.state.location.search.section, "botBubbles");
  });
  assert.equal(typeof router.state.location.state.aidenSettingsAnchor, "number");

  // ArrowUp steps backward through options and wraps from the first option to the last.
  for (let step = botBubblesIndex; step > 0; step -= 1) {
    fireEvent.keyDown(searchInput, { key: "ArrowUp" });
  }
  assert.equal(options[0].getAttribute("aria-selected"), "true");
  fireEvent.keyDown(searchInput, { key: "ArrowUp" });
  assert.equal(options[options.length - 1].getAttribute("aria-selected"), "true");
});

test("Home and End in search input keep text editing free and do not jump listbox options", async () => {
  const { searchInput } = await mountSettingsSidebar("providers");

  fireEvent.change(searchInput, { target: { value: "bot" } });

  const options = searchOptions();
  assert.ok(options.length >= 3);

  fireEvent.keyDown(searchInput, { key: "ArrowDown" });
  assert.equal(options[1].getAttribute("aria-selected"), "true");
  assert.equal(searchInput.getAttribute("aria-activedescendant"), options[1].id);

  assert.equal(fireEvent.keyDown(searchInput, { key: "End" }), true);
  assert.equal(options[1].getAttribute("aria-selected"), "true");
  assert.equal(searchInput.getAttribute("aria-activedescendant"), options[1].id);

  assert.equal(fireEvent.keyDown(searchInput, { key: "Home" }), true);
  assert.equal(options[1].getAttribute("aria-selected"), "true");
  assert.equal(searchInput.getAttribute("aria-activedescendant"), options[1].id);
});

test("pressing Enter on the Clear button clears the search query without navigating to the active option", async () => {
  const { router, searchInput } = await mountSettingsSidebar("providers");

  fireEvent.change(searchInput, { target: { value: "open links" } });
  assert.ok(screen.getByRole("listbox"));

  const clearButton = screen.getByRole("button", { name: "Clear settings search" });
  clearButton.focus();

  const enterNotPrevented = fireEvent.keyDown(clearButton, { key: "Enter" });
  assert.equal(enterNotPrevented, true);
  assert.equal(router.state.location.search.section, "providers");

  fireEvent.click(clearButton);
  assert.equal((searchInput as HTMLInputElement).value, "");
  assert.equal(screen.queryByRole("listbox"), null);
  assert.equal(searchInput.getAttribute("aria-expanded"), "false");
  assert.equal(router.state.location.search.section, "providers");
});

test("searching 'connect' disambiguates Skills & Connectors and Connections with matching tabs", async () => {
  const { router, searchInput } = await mountSettingsSidebar("providers");

  fireEvent.change(searchInput, { target: { value: "connect" } });

  const listbox = screen.getByRole("listbox");
  assert.equal(listbox.querySelectorAll('button:not([role="option"])').length, 0);
  assert.ok(listbox.textContent?.includes("Skills, MCP connectors & hooks"));
  assert.ok(listbox.textContent?.includes("Paired devices & local apps"));

  const options = searchOptions();
  assert.ok(options.every((option) => option.getAttribute("tabindex") === "-1"));

  const connectorsOption = options.find(
    (option) => option.getAttribute("aria-label") === "Skills & Connectors: Connectors, Tab",
  );
  const otherAppsOption = options.find(
    (option) => option.getAttribute("aria-label") === "Connections: Apps using Aiden, Tab",
  );
  assert.ok(connectorsOption);
  assert.ok(otherAppsOption);
  assert.equal(
    document.getElementById(connectorsOption.getAttribute("aria-describedby") ?? "")?.textContent,
    "Skills, MCP connectors & hooks",
  );
  assert.equal(
    document.getElementById(otherAppsOption.getAttribute("aria-describedby") ?? "")?.textContent,
    "Paired devices & local apps",
  );

  const labels = options.map((option) => option.textContent ?? "");
  assert.ok(labels.some((text) => /Connectors.*Tab/u.test(text)));
  assert.ok(labels.some((text) => /Control this device.*Tab/u.test(text)));
  assert.ok(labels.some((text) => /Control other devices.*Tab/u.test(text)));
  assert.ok(labels.some((text) => /Apps using Aiden.*Tab/u.test(text)));

  // Clicking a nested tab opens that exact tab.
  fireEvent.click(otherAppsOption);
  await waitFor(() => {
    assert.equal(router.state.location.search.section, "otherApps");
  });
});

test("on Linux where Devices & Bots collapses to Bots, searching 'message each other' keeps Bots clickable as a presentation header and surfaces Bot messaging", async () => {
  const { router, searchInput } = await mountSettingsSidebar("providers", LINUX_CAPABILITIES);

  fireEvent.change(searchInput, { target: { value: "message each other" } });

  const listbox = screen.getByRole("listbox", { name: "Settings search results" });
  assert.equal(listbox.querySelectorAll('button:not([role="option"])').length, 0);

  const botsHeader = listbox.querySelector('[role="presentation"]');
  assert.equal(botsHeader?.textContent, "Bots");

  const options = searchOptions();
  assert.equal(options.length, 1);
  assert.equal(options[0].getAttribute("tabindex"), "-1");
  assert.equal(options[0].getAttribute("aria-label"), "Bots: Bot messaging, Section");
  assert.match(options[0].textContent ?? "", /Bot messaging.*Section/u);

  fireEvent.click(botsHeader!);
  await waitFor(() => {
    assert.equal(router.state.location.search.section, "bots");
  });
});

test("pressing Escape clears the query, resets selection, blurs input, and restores browse mode", async () => {
  const { searchInput } = await mountSettingsSidebar("providers");

  searchInput.focus();
  fireEvent.change(searchInput, { target: { value: "bot" } });
  fireEvent.keyDown(searchInput, { key: "ArrowDown" });
  assert.ok(screen.getByRole("listbox"));

  fireEvent.keyDown(searchInput, { key: "Escape" });

  assert.equal((searchInput as HTMLInputElement).value, "");
  assert.equal(screen.queryByRole("listbox"), null);
  assert.equal(searchInput.getAttribute("aria-expanded"), "false");
  assert.equal(searchInput.getAttribute("aria-controls"), null);
  assert.equal(searchInput.getAttribute("aria-activedescendant"), null);
  assert.notEqual(document.activeElement, searchInput);

  const liveRegion = document.querySelector('[role="status"][aria-live="polite"]');
  assert.equal(liveRegion?.textContent, "");
});

test("no-match search announces 0 matching settings without mounting an empty listbox", async () => {
  const { searchInput } = await mountSettingsSidebar("providers");

  fireEvent.change(searchInput, { target: { value: "not-a-real-settings-section" } });

  assert.equal(screen.getByRole("combobox", { name: "Search settings" }), searchInput);
  assert.equal(searchInput.getAttribute("aria-expanded"), "false");
  assert.equal(searchInput.getAttribute("aria-controls"), null);
  assert.equal(searchInput.getAttribute("aria-activedescendant"), null);
  assert.equal(screen.queryByRole("listbox"), null);
  assert.equal(screen.getAllByText(/No settings match “not-a-real-settings-section”/u).length, 1);

  const liveRegion = document.querySelector('[role="status"][aria-live="polite"]');
  assert.equal(liveRegion?.textContent, "0 matching settings");
});

test("SettingsDirtyContext intercepts sidebar, tab, and Back navigation when an inline form is dirty and clears on save", async () => {
  const history = createMemoryHistory({
    initialEntries: ["/", "/settings?section=limits"],
  });
  let overrides: Record<string, { reserveTokens?: number; keepRecentTokens?: number }> = {};

  const rootRoute = createRootRoute({ component: () => <Outlet /> });
  const indexRoute = createRoute({
    getParentRoute: () => rootRoute,
    path: "/",
    component: () => <div>Home screen</div>,
  });
  const settingsRoute = createRoute({
    getParentRoute: () => rootRoute,
    path: "/settings",
    validateSearch: parseSettingsSearch,
    component: function DirtySettingsRoute() {
      const navigate = useNavigate();
      const [search, setSearch] = React.useState("");
      const [, forceUpdate] = React.useReducer((c: number) => c + 1, 0);
      const { section: requested } = settingsRoute.useSearch();
      const section = resolveSettingsSection(requested, FULL_CAPABILITIES);
      const pages = availableSettingsPages(FULL_CAPABILITIES);
      const activePage = pages.find((page) => page.id === pageFor(section).id)!;
      const rows = pages.map((page) => ({ page, target: page.tabs[0]!, targets: page.tabs }));

      const dirtyFormsRef = React.useRef(new Set<string>());
      const dirtyRegistry = React.useMemo<SettingsDirtyRegistry>(
        () => ({
          setDirty: (id, isDirty) => {
            if (isDirty) dirtyFormsRef.current.add(id);
            else dirtyFormsRef.current.delete(id);
          },
        }),
        [],
      );
      const [pendingNavigation, setPendingNavigation] = React.useState<(() => void) | null>(null);
      const guardNavigation = (action: () => void) => {
        if (dirtyFormsRef.current.size > 0) {
          setPendingNavigation(() => action);
          return;
        }
        action();
      };
      const open = (next: SettingsSection) => {
        const run = () => void navigate({ ...settingsLocation(next), replace: true });
        if (next === section) {
          run();
          return;
        }
        guardNavigation(run);
      };

      return (
        <>
          <SettingsSidebar
            search={search}
            onSearchChange={setSearch}
            rows={rows}
            activePageId={activePage.id}
            activeSection={section}
            onSelect={open}
            onCompactSelect={() => {}}
            onBack={() => guardNavigation(() => history.back())}
          />
          <SettingsDirtyContext.Provider value={dirtyRegistry}>
            <SettingsPageTabs page={activePage} section={section} onSelect={open}>
              {section === "limits" ? (
                <CompactionBudgetSettings
                  overrides={overrides}
                  modelKeys={["openai/gpt-5"]}
                  disabled={false}
                  onSave={async (modelKey, budget) => {
                    if (budget) overrides = { ...overrides, [modelKey]: budget };
                    else {
                      const next = { ...overrides };
                      delete next[modelKey];
                      overrides = next;
                    }
                    forceUpdate();
                  }}
                />
              ) : (
                <div>Section: {section}</div>
              )}
            </SettingsPageTabs>
          </SettingsDirtyContext.Provider>
          <AlertDialog
            open={pendingNavigation !== null}
            onOpenChange={(nextOpen) => {
              if (!nextOpen) setPendingNavigation(null);
            }}
            title="Discard unsaved changes?"
            description="You have unsaved changes on this page. Leaving now will discard them."
            cancelLabel="Keep editing"
            confirmLabel="Discard changes"
            confirmVariant="destructive"
            onConfirm={() => {
              const action = pendingNavigation;
              dirtyFormsRef.current.clear();
              setPendingNavigation(null);
              action?.();
            }}
          />
        </>
      );
    },
  });

  const router = createRouter({
    routeTree: rootRoute.addChildren([indexRoute, settingsRoute]),
    history,
  });
  await router.load();
  await act(async () => {
    render(<RouterProvider router={router} />);
  });

  // Expand compaction budgets and type an unsaved draft.
  fireEvent.click(screen.getByRole("button", { name: /Model compaction budgets/u }));
  const modelInput = screen.getByLabelText("Model for compaction budget") as HTMLInputElement;
  const reserveInput = screen.getByLabelText("Compaction reserved tokens") as HTMLInputElement;
  fireEvent.change(modelInput, { target: { value: "openai/gpt-5" } });
  fireEvent.change(reserveInput, { target: { value: "12000" } });

  // 1. Clicking another tab pauses navigation; Keep editing preserves typed values.
  const providersTab = screen.getByRole("tab", { name: "Providers" });
  fireEvent.mouseDown(providersTab, { button: 0 });
  fireEvent.click(providersTab);
  await screen.findByRole("alertdialog", { name: "Discard unsaved changes?" });
  assert.equal(router.state.location.search.section, "limits");

  fireEvent.click(screen.getByRole("button", { name: "Keep editing" }));
  await waitFor(() => assert.equal(screen.queryByRole("alertdialog") === null, true));
  assert.equal(router.state.location.search.section, "limits");
  assert.equal(modelInput.value, "openai/gpt-5");
  assert.equal(reserveInput.value, "12000");

  // 2. Clicking Back to app pauses navigation; Keep editing stays on limits.
  fireEvent.click(screen.getByRole("button", { name: "Back to app" }));
  await screen.findByRole("alertdialog", { name: "Discard unsaved changes?" });
  fireEvent.click(screen.getByRole("button", { name: "Keep editing" }));
  await waitFor(() => assert.equal(screen.queryByRole("alertdialog") === null, true));
  assert.equal(router.state.location.pathname, "/settings");

  // 3. Clicking a sidebar item and choosing Discard changes completes navigation.
  fireEvent.click(screen.getByRole("button", { name: "Preferences" }));
  await screen.findByRole("alertdialog", { name: "Discard unsaved changes?" });
  fireEvent.click(screen.getByRole("button", { name: "Discard changes" }));
  await waitFor(() => {
    assert.equal(router.state.location.search.section, "appearance");
  });

  // 4. Returning to limits, editing, and saving clears dirty state so navigation proceeds with no prompt.
  fireEvent.click(screen.getByRole("button", { name: "Models & Providers" }));
  await waitFor(() => {
    assert.equal(router.state.location.search.section, "providers");
  });
  const limitsTab = screen.getByRole("tab", { name: "Context & Limits" });
  fireEvent.mouseDown(limitsTab, { button: 0 });
  fireEvent.click(limitsTab);
  await waitFor(() => {
    assert.equal(router.state.location.search.section, "limits");
  });
  fireEvent.click(screen.getByRole("button", { name: /Model compaction budgets/u }));
  fireEvent.change(screen.getByLabelText("Model for compaction budget"), {
    target: { value: "openai/gpt-5" },
  });
  fireEvent.change(screen.getByLabelText("Compaction reserved tokens"), {
    target: { value: "16000" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Save budget" }));
  await waitFor(() => assert.equal(overrides["openai/gpt-5"]?.reserveTokens, 16000));

  fireEvent.click(screen.getByRole("button", { name: "Back to app" }));
  await waitFor(() => {
    assert.equal(router.state.location.pathname, "/");
  });
  assert.equal(screen.queryByRole("alertdialog") === null, true);
});

test("useSettingsDirtyState unregisters on unmount", () => {
  const dirtyIds = new Set<string>();
  const registry: SettingsDirtyRegistry = {
    setDirty: (id, isDirty) => {
      if (isDirty) dirtyIds.add(id);
      else dirtyIds.delete(id);
    },
  };
  function Probe({ dirty }: { dirty: boolean }) {
    useSettingsDirtyState(dirty);
    return null;
  }
  const view = render(
    <SettingsDirtyContext.Provider value={registry}>
      <Probe dirty />
    </SettingsDirtyContext.Provider>,
  );
  assert.equal(dirtyIds.size, 1);
  view.unmount();
  assert.equal(dirtyIds.size, 0);
});
